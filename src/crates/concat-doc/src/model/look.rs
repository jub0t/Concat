// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! What titles and shapes are: the two items that draw their own
//! picture. And the look a caption lane gives the titles on it.
//!
//! Sizes are shares of the frame's height (a title's line length of its
//! width), so what was composed against one frame size lands the same at
//! another.

use super::ids::Raw;
use super::sequence::Color;
use super::words::word_spans;

/// Offsets from a title's four original corners, clockwise from top left.
/// Each pair is measured in widths and heights of the unturned text block.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Perspective(pub [[f64; 2]; 4]);

impl Perspective {
    /// Destinations in the unit square's coordinate system.
    pub fn corners(self) -> [[f64; 2]; 4] {
        let [a, b, c, d] = self.0;
        [
            a,
            [1.0 + b[0], b[1]],
            [1.0 + c[0], 1.0 + c[1]],
            [d[0], 1.0 + d[1]],
        ]
    }

    /// A finite, convex quad, with a little room before a corner folds
    /// across its opposite edge and the projective map becomes singular.
    pub fn valid(self) -> bool {
        let p = self.corners();
        self.0.iter().flatten().all(|v| v.abs() <= 4.0)
            && (0..4).all(|i| Self::side(p[i], p[(i + 1) % 4], p[(i + 2) % 4]) >= 0.01)
    }

    /// Whether a point in block coordinates is on the warped title.
    pub fn contains(self, point: [f64; 2]) -> bool {
        let p = self.corners();
        (0..4).all(|i| Self::side(p[i], p[(i + 1) % 4], point) >= -1e-9)
    }

    fn side(a: [f64; 2], b: [f64; 2], p: [f64; 2]) -> f64 {
        (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
    }
}

/// A title: its words and their look.
#[derive(Clone, PartialEq, Debug)]
pub struct Title {
    /// The words, newlines and all.
    pub content: String,
    /// The family, as CSS names one; may be a font the person added.
    pub font_family: String,
    /// The cap height, as a share of the frame's height; above zero.
    pub font_size: f64,
    /// The weight on CSS's scale, 100 to 900.
    pub font_weight: f64,
    /// Italic.
    pub italic: bool,
    /// Underlined.
    pub underline: bool,
    /// Struck through.
    pub strikethrough: bool,
    /// The fill.
    pub color: Color,
    /// How much of the whole title shows, 0 to 1, over the item's own
    /// opacity.
    pub opacity: f64,
    /// How the lines sit in their block, and which point of it the
    /// item's position pins.
    pub align: TextAlign,
    /// How the words are cased when drawn; the words themselves stay.
    pub case: TextCase,
    /// Baseline to baseline as a multiple of the size; at least 0.5.
    pub line_height: f64,
    /// Extra space between letters, in shares of the frame's height.
    pub tracking: f64,
    /// The longest a line runs before it wraps, as a share of the
    /// frame's width; zero is no limit.
    pub max_width: f64,
    /// The block's height; zero is the words' own.
    pub max_height: f64,
    /// Where the four corners of the painted block land.
    pub perspective: Perspective,
    /// The outline's colour.
    pub stroke_color: Color,
    /// The outline's thickness; zero is none.
    pub stroke_width: f64,
    /// A drop shadow.
    pub shadow: bool,
    /// A plate behind the words, or none.
    pub plate: Option<Color>,
    /// The air between the words and the plate's sides; not below zero.
    pub plate_padding_x: f64,
    /// The same above and below.
    pub plate_padding_y: f64,
    /// The plate's corner radius; not below zero.
    pub plate_radius: f64,
    /// What the letters wear beyond the fields above, or none. Boxed: few
    /// titles have one, and every item is as large as the largest thing
    /// it can show.
    pub finish: Option<Box<Finish>>,
    /// Stretches of the words with a look of their own, in order, apart
    /// and inside the words.
    pub runs: Vec<TextRun>,
    /// When each word is said, for a caption heard from speech: in order,
    /// apart and inside the words. Empty for a title typed in.
    pub words: Vec<TimedWord>,
    /// How each word looks by where it stands against the word being
    /// said, or none: a title with timed words and looks for them is
    /// drawn a word at a time. Boxed: few titles have them, and every
    /// item is as large as the largest thing it can show.
    pub word_looks: Option<Box<WordLooks>>,
}

impl Default for Title {
    /// "Your text" as the window places a title.
    fn default() -> Title {
        Title {
            content: "Your text".to_owned(),
            font_family: "Hanken Grotesk".to_owned(),
            font_size: 0.09,
            font_weight: 700.0,
            italic: false,
            underline: false,
            strikethrough: false,
            color: Color::WHITE,
            opacity: 1.0,
            align: TextAlign::Center,
            case: TextCase::Original,
            line_height: 1.2,
            tracking: 0.0,
            max_width: 0.0,
            max_height: 0.0,
            perspective: Perspective::default(),
            stroke_color: Color::BLACK,
            stroke_width: 0.0,
            shadow: true,
            plate: None,
            plate_padding_x: 0.0315,
            plate_padding_y: 0.018,
            plate_radius: 0.0135,
            finish: None,
            runs: Vec::new(),
            words: Vec::new(),
            word_looks: None,
        }
    }
}

/// What a title's letters wear beyond one colour, one outline and the
/// plain shadow. Every length is a multiple of the title's `font_size`, so
/// a look keeps its proportions at any size. From the back: the plate, the
/// `shadows` in order, the title's plain shadow, the `depth`, the outlines
/// from the widest in, the fill.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Finish {
    /// The fill as a blend, for letters whose run gives no colour.
    pub blend: Option<TextBlend>,
    /// Colours the letters take in turn, instead of the fill or the blend.
    pub turns: Vec<Color>,
    /// The turns go word by word rather than letter by letter.
    pub turn_words: bool,
    /// The letters are open: outlines, and what lies behind; no fill.
    pub hollow: bool,
    /// Outlines past the title's own, from the inside out, each beyond the
    /// one before it.
    pub outlines: Vec<TextOutline>,
    /// Shadows and glows, the furthest back first.
    pub shadows: Vec<TextShadow>,
    /// Sides, as if the letters were cut from something thick.
    pub depth: Option<TextDepth>,
    /// How the plate is cut, where the title has one.
    pub plate: Option<PlateCut>,
}

/// A fill that runs through colours.
#[derive(Clone, PartialEq, Debug)]
pub struct TextBlend {
    /// The colours in order of where they stand; two at one place are a
    /// hard edge.
    pub stops: Vec<BlendStop>,
    /// Which way it runs, in degrees: 0 left to right, 90 down.
    pub angle: f64,
    /// Over the whole block rather than each line by itself.
    pub whole: bool,
}

/// One colour of a blend.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct BlendStop {
    /// Where it stands, 0 to 1.
    pub at: f64,
    /// The colour.
    pub color: Color,
}

/// One outline of a [`Finish`].
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TextOutline {
    /// Its colour.
    pub color: Color,
    /// How far it reaches past what is inside it; not below zero.
    pub width: f64,
}

/// One shadow under a title's letters, or a glow when it has no distance.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TextShadow {
    /// Its colour; the alpha is its strength.
    pub color: Color,
    /// Which way it falls, in degrees: 90 straight down.
    pub angle: f64,
    /// How far it falls; not below zero.
    pub distance: f64,
    /// How soft it is; not below zero.
    pub blur: f64,
    /// How much fatter than the letters it is; not below zero.
    pub spread: f64,
}

/// The sides of a title's letters.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TextDepth {
    /// Their colour.
    pub color: Color,
    /// Which way they run back, in degrees: 90 straight down.
    pub angle: f64,
    /// How far back; not below zero.
    pub distance: f64,
}

/// How a title's plate is cut.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct PlateCut {
    /// One for each line, as wide as its words, rather than one block.
    pub by_line: bool,
    /// How far its sides lean, as a share of its height, -2 to 2.
    pub slant: f64,
    /// How far down its line it starts, 0 to 0.95: a marker's stroke.
    pub top: f64,
    /// An edge round it.
    pub edge: Option<Color>,
    /// The edge's thickness; not below zero.
    pub edge_width: f64,
}

/// How the captions on a caption lane look and where they sit: the one
/// look that restyling the lane gives every caption on it.
///
/// The captions themselves stay ordinary titles on the lane, each with
/// the whole of its look, so whatever draws a title draws a caption, and
/// a caption restyled on its own is a title like any other. The lane's
/// look is what the next caption placed there takes, and what "apply to
/// all" puts back on every one.
#[derive(Clone, PartialEq, Debug)]
pub struct CaptionLook {
    /// The look, as a title holds it, its words' looks included. It has no words, no runs and no timed words of its own:
    /// each caption's words, any of them styled apart and when each is
    /// said are the caption's.
    pub title: Title,
    /// Down from centred, as a share of the frame's height: where a
    /// caption's `picture.offset_y` is put.
    pub offset_y: f64,
}

impl CaptionLook {
    /// The look a caption wears, as a lane keeps it: the caption's title
    /// without its words, the stretches of them styled apart and when each
    /// is said, and where it sits. The one way a look is read off a
    /// caption, so a look and a caption's own are told apart by the look
    /// alone and never by words one of them still carried.
    pub fn of(title: &Title, offset_y: f64) -> CaptionLook {
        CaptionLook {
            title: Title {
                content: String::new(),
                runs: Vec::new(),
                words: Vec::new(),
                ..title.clone()
            },
            offset_y,
        }
    }

    /// A caption of these words in this look: the look's title, with the
    /// words, the stretches of them styled apart and when each is said.
    pub fn title_for(
        &self,
        content: impl Into<String>,
        runs: Vec<TextRun>,
        words: Vec<TimedWord>,
    ) -> Title {
        Title {
            content: content.into(),
            runs,
            words,
            ..self.title.clone()
        }
    }
}

impl Default for CaptionLook {
    /// A title's own look, with no words, centred.
    fn default() -> CaptionLook {
        CaptionLook {
            title: Title {
                content: String::new(),
                ..Title::default()
            },
            offset_y: 0.0,
        }
    }
}

/// A stretch of a title's words with a look of its own over the
/// title's. `start` and `end` count characters (Unicode scalar values)
/// into the words; `end` is one past the last, and is after `start`.
/// Each field left `None` is the title's.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct TextRun {
    /// The first character.
    pub start: u32,
    /// One past the last.
    pub end: u32,
    /// The fill.
    pub color: Option<Color>,
    /// The size as a multiple of the title's, 0.1 to 10.
    pub font_scale: Option<f64>,
    /// The weight, 100 to 900.
    pub font_weight: Option<f64>,
    /// Italic or upright.
    pub italic: Option<bool>,
    /// Underlined or not.
    pub underline: Option<bool>,
    /// Struck through or not.
    pub strikethrough: Option<bool>,
    /// The outline's colour.
    pub stroke_color: Option<Color>,
}

/// When one word of a title is said: seconds into the title's own content
/// time (zero where the item showed it from when it was placed), and the
/// characters it is. `from` and `to` count characters (Unicode scalar
/// values) into the words as [`TextRun`]'s ends do; `to` is one past the
/// last, and is after `from`.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct TimedWord {
    /// When it starts being said.
    pub start: f64,
    /// When it has been said; not before `start`.
    pub end: f64,
    /// Its first character.
    pub from: u32,
    /// One past its last.
    pub to: u32,
    /// A word that matters more than the rest, drawn in its title's
    /// keyword look.
    pub keyword: bool,
}

/// Some of a word's look over its title's. Each field left `None` keeps
/// what the word had.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct WordLook {
    /// The fill.
    pub color: Option<Color>,
    /// A rounded box behind the word alone.
    pub plate: Option<Color>,
    /// The size as a multiple of the title's, 0.1 to 10.
    pub scale: Option<f64>,
    /// How much of the word shows, 0 to 1.
    pub opacity: Option<f64>,
    /// The outline's colour.
    pub stroke_color: Option<Color>,
    /// The weight, 100 to 900.
    pub font_weight: Option<f64>,
}

impl WordLook {
    /// Whether it changes nothing.
    pub fn is_empty(&self) -> bool {
        *self == WordLook::default()
    }

    /// This look with `top` over it: each field `top` sets is `top`'s.
    pub fn under(self, top: WordLook) -> WordLook {
        WordLook {
            color: top.color.or(self.color),
            plate: top.plate.or(self.plate),
            scale: top.scale.or(self.scale),
            opacity: top.opacity.or(self.opacity),
            stroke_color: top.stroke_color.or(self.stroke_color),
            font_weight: top.font_weight.or(self.font_weight),
        }
    }
}

/// Where a word stands against the word being said.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum WordTime {
    /// Not said yet.
    Upcoming,
    /// Being said.
    Spoken,
    /// Said already.
    Said,
}

/// How a caption's words look by where each stands against the word
/// being said: a look for each, laid over the title's in this order - the
/// title's own; `other_line` for a word on a line of the screen other than
/// the one being said; `keyword` for a keyword; then `upcoming`, `spoken`
/// or `said` by its time, so the spoken look wins over the keyword's for
/// what it sets.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct WordLooks {
    /// A word not said yet.
    pub upcoming: WordLook,
    /// The word being said.
    pub spoken: WordLook,
    /// A word said already.
    pub said: WordLook,
    /// A keyword.
    pub keyword: WordLook,
    /// A word on another line of the screen than the word being said.
    pub other_line: WordLook,
    /// How the spoken word comes in, or none for at once.
    pub motion: Option<WordMotion>,
    /// Spoken colours the captions of a lane take in turn, or none for
    /// the spoken look's own.
    pub variety: Option<WordVariety>,
}

impl WordLooks {
    /// A word's look over its title's: see [`WordLooks`] for the order.
    pub fn resolve(&self, time: WordTime, keyword: bool, other_line: bool) -> WordLook {
        let mut look = WordLook::default();
        if other_line {
            look = look.under(self.other_line);
        }
        if keyword {
            look = look.under(self.keyword);
        }
        look.under(match time {
            WordTime::Upcoming => self.upcoming,
            WordTime::Spoken => self.spoken,
            WordTime::Said => self.said,
        })
    }

    /// Whether the looks change anything as the words are said.
    pub fn is_plain(&self) -> bool {
        self.upcoming.is_empty()
            && self.spoken.is_empty()
            && self.said.is_empty()
            && self.keyword.is_empty()
            && self.other_line.is_empty()
            && self.motion.is_none()
            && self
                .variety
                .as_ref()
                .is_none_or(|variety| variety.colors.is_empty())
    }
}

/// How the spoken word comes in.
#[derive(Clone, PartialEq, Debug)]
pub struct WordMotion {
    /// The move.
    pub kind: WordMotionKind,
    /// How long it takes, from the word's start; not below zero.
    pub seconds: f64,
}

/// The ways a spoken word comes in.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum WordMotionKind {
    /// Grows past its size and settles, about its centre.
    Pop,
    /// Drops in and bounces.
    Bounce,
    /// Rises into place as it fades in.
    Rise,
    /// Fades in.
    Fade,
    /// A move this build does not know: drawn at once.
    Unknown(Raw),
}

/// Spoken colours the captions of a lane take one after another, so two
/// captions in a row are told apart.
#[derive(Clone, PartialEq, Debug)]
pub struct WordVariety {
    /// The colours.
    pub colors: Vec<Color>,
    /// In which order.
    pub order: VarietyOrder,
}

/// The order a lane's captions take [`WordVariety`]'s colours in.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum VarietyOrder {
    /// One after the other, round again.
    Sequence,
    /// Mixed, the same way every time, never the same twice in a row.
    Shuffle,
    /// An order this build does not know: in sequence.
    Unknown(Raw),
}

impl WordVariety {
    /// Which colour the caption `index` along its lane takes, given the
    /// one the caption before it took (none for the first): in sequence,
    /// the index round the colours; shuffled, a pick made from the index
    /// alone among the colours but the one before. None with no colours.
    pub fn pick(&self, index: usize, before: Option<usize>) -> Option<usize> {
        let count = self.colors.len();
        if count == 0 {
            return None;
        }
        Some(match (&self.order, before) {
            (VarietyOrder::Shuffle, Some(before)) if count > 1 => {
                let step = (mix(index as u64) % (count as u64 - 1)) as usize;
                (before % count + 1 + step) % count
            }
            (VarietyOrder::Shuffle, _) => (mix(index as u64) % count as u64) as usize,
            _ => index % count,
        })
    }
}

/// A number's bits stirred: the same number in, the same out, and
/// neighbours far apart.
fn mix(seed: u64) -> u64 {
    let mut z = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// `words`, timed in `old`, moved onto `new`: a word whose text is still
/// there, in the same order among the others kept, keeps its times on its
/// new characters; a word changed or gone loses them, and a word added has
/// none. Words are as [`word_spans`] has them; a timed word is matched by its
/// own characters in `old`.
pub fn realign_words(old: &str, words: &[TimedWord], new: &str) -> Vec<TimedWord> {
    if words.is_empty() {
        return Vec::new();
    }
    if let Some(moved) = respaced(old, words, new) {
        return moved;
    }
    let old_chars: Vec<char> = old.chars().collect();
    let said: Vec<String> = words
        .iter()
        .map(|word| {
            let from = (word.from as usize).min(old_chars.len());
            let to = (word.to as usize).clamp(from, old_chars.len());
            old_chars[from..to].iter().collect()
        })
        .collect();
    let now = word_spans(new);
    // The longest run of the old words found in order among the new: a
    // table of how many match from each pair on.
    let (n, m) = (said.len(), now.len());
    let mut longest = vec![0u32; (n + 1) * (m + 1)];
    let at = |i: usize, j: usize| i * (m + 1) + j;
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            longest[at(i, j)] = if said[i] == now[j].0 {
                longest[at(i + 1, j + 1)] + 1
            } else {
                longest[at(i + 1, j)].max(longest[at(i, j + 1)])
            };
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if said[i] == now[j].0 {
            out.push(TimedWord {
                from: now[j].1,
                to: now[j].2,
                ..words[i]
            });
            i += 1;
            j += 1;
        } else if longest[at(i + 1, j)] >= longest[at(i, j + 1)] {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

/// `words` on `new` where it is `old` with only its spaces and line breaks
/// other than they were: every word is still there. None where it is not.
fn respaced(old: &str, words: &[TimedWord], new: &str) -> Option<Vec<TimedWord>> {
    let dense = |text: &str| -> Vec<(char, u32)> {
        (0..)
            .zip(text.chars())
            .filter(|(_, c)| !c.is_whitespace())
            .map(|(at, c)| (c, at))
            .collect()
    };
    let (before, after) = (dense(old), dense(new));
    let same = before.len() == after.len() && before.iter().zip(&after).all(|(a, b)| a.0 == b.0);
    if !same {
        return None;
    }
    let moved = words.iter().filter_map(|word| {
        // Its first character and its last, where each is now.
        let first = before.iter().position(|(_, at)| *at >= word.from)?;
        let last = before.iter().rposition(|(_, at)| *at < word.to)?;
        (first <= last).then(|| TimedWord {
            from: after[first].1,
            to: after[last].1 + 1,
            ..*word
        })
    });
    Some(moved.collect())
}

/// The first of a title's timed words that breaks their rules - empty,
/// past the words, overlapping or before the one before it, or timed with
/// something not a number or ending before it starts - or none.
pub(crate) fn bad_word(title: &Title) -> Option<usize> {
    let chars = title.content.chars().count();
    let mut after_last = 0_u32;
    title.words.iter().position(|word| {
        let fits = usize::try_from(word.to).is_ok_and(|to| to <= chars);
        let timed = word.start.is_finite() && word.end.is_finite() && word.end >= word.start;
        let bad = word.from >= word.to || word.from < after_last || !fits || !timed;
        after_last = after_last.max(word.to);
        bad
    })
}

/// `words` with every one that breaks their rules for `content` left out
/// (see [`TimedWord`]), so what is left can be kept in a title.
pub fn tidy_words(content: &str, words: &[TimedWord]) -> Vec<TimedWord> {
    let chars = content.chars().count();
    let mut after_last = 0_u32;
    let mut out = Vec::with_capacity(words.len());
    for word in words {
        let fits = usize::try_from(word.to).is_ok_and(|to| to <= chars);
        let timed = word.start.is_finite() && word.end.is_finite() && word.end >= word.start;
        if word.from < word.to && word.from >= after_last && fits && timed {
            after_last = word.to;
            out.push(*word);
        }
    }
    out
}

/// How a title's lines sit in their block.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum TextAlign {
    /// On a shared left edge, where the item's position is.
    Left,
    /// Centred on each other and on the item's position.
    Center,
    /// On a shared right edge.
    Right,
    /// An alignment this build does not know.
    Unknown(Raw),
}

/// How a title's words are cased when drawn.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum TextCase {
    /// All upper case.
    Upper,
    /// All lower case.
    Lower,
    /// Lower case, sentences capitalised.
    Sentence,
    /// As written.
    Original,
    /// A casing this build does not know.
    Unknown(Raw),
}

/// A shape: one figure, how it is painted, and its size.
#[derive(Clone, PartialEq, Debug)]
pub struct ShapeStyle {
    /// The figure.
    pub kind: ShapeKind,
    /// Its width, or a line's length, as a share of the frame's height;
    /// not below zero.
    pub width: f64,
    /// Its height; zero is the figure's own proportion of its width.
    pub height: f64,
    /// How round its corners are, 0 to 1.
    pub corner_radius: f64,
    /// A polygon's sides, 3 to 12.
    pub sides: u32,
    /// A star's points, 3 to 24.
    pub points: u32,
    /// How far out a star's inner corners sit, 0 to 1 of its radius.
    pub inner_radius: f64,
    /// The inside, or none for an outline alone.
    pub fill: Option<Color>,
    /// The inside blended into a second colour, or `fill` alone.
    pub gradient: Option<Gradient>,
    /// The outline's colour, or none; a line is all outline and falls
    /// back to the fill.
    pub stroke: Option<Color>,
    /// The outline's thickness; not below zero.
    pub stroke_width: f64,
    /// Where the outline sits on the edge.
    pub stroke_align: StrokeAlign,
    /// The outline's pattern.
    pub dash: StrokeDash,
    /// The outline drawn from here, 0 to 1 of the way round.
    pub trim_start: f64,
    /// To here.
    pub trim_end: f64,
    /// What a line's start wears; none is the kind's own.
    pub start_head: Option<LineHead>,
    /// What its end wears; none is the kind's own.
    pub end_head: Option<LineHead>,
    /// A shadow or a glow, or none.
    pub shadow: Option<ShapeShadow>,
}

impl Default for ShapeStyle {
    /// A white square, a third of the frame's height across.
    fn default() -> ShapeStyle {
        ShapeStyle {
            kind: ShapeKind::Square,
            width: 0.35,
            height: 0.0,
            corner_radius: 0.0,
            sides: 6,
            points: 5,
            inner_radius: 0.45,
            fill: Some(Color::WHITE),
            gradient: None,
            stroke: None,
            stroke_width: 0.012,
            stroke_align: StrokeAlign::Center,
            dash: StrokeDash::Solid,
            trim_start: 0.0,
            trim_end: 1.0,
            start_head: None,
            end_head: None,
            shadow: None,
        }
    }
}

/// Which figure a shape draws.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum ShapeKind {
    /// A rectangle, square until given a height.
    Square,
    /// An ellipse, a disc until given a height.
    Circle,
    /// Point up.
    Triangle,
    /// A rectangle leaning right.
    Parallelogram,
    /// A rectangle narrower at the top.
    Trapezoid,
    /// A straight stroke.
    Line,
    /// A line with an arrowhead on its end.
    Arrow,
    /// A regular polygon, a point up.
    Polygon,
    /// A star.
    Star,
    /// A heart.
    Heart,
    /// A figure this build does not know.
    Unknown(Raw),
}

/// A blend of a shape's fill into a second colour.
#[derive(Clone, PartialEq, Debug)]
pub struct Gradient {
    /// The colour it ends in.
    pub color: Color,
    /// Which way a straight blend runs, in degrees: 0 left to right.
    pub angle: f64,
    /// Out from the middle instead of straight across.
    pub radial: bool,
}

/// A shadow under a shape, or a glow round it.
#[derive(Clone, PartialEq, Debug)]
pub struct ShapeShadow {
    /// Its colour; the alpha is its strength.
    pub color: Color,
    /// Which way it falls, in degrees: 90 is straight down.
    pub angle: f64,
    /// How far from the shape; not below zero.
    pub distance: f64,
    /// How soft; not below zero.
    pub blur: f64,
}

/// Where an outline sits on a figure's edge.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum StrokeAlign {
    /// Half in, half out.
    Center,
    /// All inside.
    Inside,
    /// All outside.
    Outside,
    /// A placing this build does not know.
    Unknown(Raw),
}

/// An outline's pattern.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum StrokeDash {
    /// Unbroken.
    Solid,
    /// Dashes.
    Dashed,
    /// Dots.
    Dotted,
    /// A pattern this build does not know.
    Unknown(Raw),
}

/// What a line wears on an end.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum LineHead {
    /// The line's own round end.
    None,
    /// Two strokes, open.
    Arrow,
    /// A filled point.
    Triangle,
    /// A filled dot.
    Circle,
    /// A short bar across.
    Bar,
    /// A head this build does not know.
    Unknown(Raw),
}

impl Title {
    /// The words as they are painted, in the title's case, and the runs
    /// moved onto the characters their own became: a case can turn one
    /// character into two (a German sharp s, upper-cased, is "SS"), so a
    /// run's ends count characters of what is painted, not of what was
    /// typed. A case this build does not know paints the words as typed.
    pub fn display(&self) -> (String, Vec<TextRun>) {
        let (out, starts) = self.cased();
        let count = starts.last().copied().unwrap_or(0);
        let at = |i: u32| starts.get(i as usize).copied().unwrap_or(count);
        let runs = self
            .runs
            .iter()
            .map(|run| TextRun {
                start: at(run.start),
                end: at(run.end),
                ..run.clone()
            })
            .filter(|run| run.end > run.start)
            .collect();
        (out, runs)
    }

    /// The words in the title's case, and where each typed character starts
    /// among the painted ones, with one past the last.
    pub fn cased(&self) -> (String, Vec<u32>) {
        let mut out = String::with_capacity(self.content.len());
        let mut starts: Vec<u32> = Vec::with_capacity(self.content.len() + 1);
        let mut count: u32 = 0;
        let mut sentence_start = true;
        for c in self.content.chars() {
            starts.push(count);
            let mut push = |s: &mut String, piece: &mut dyn Iterator<Item = char>| {
                for p in piece {
                    s.push(p);
                    count += 1;
                }
            };
            match self.case {
                TextCase::Upper => push(&mut out, &mut c.to_uppercase()),
                TextCase::Lower => push(&mut out, &mut c.to_lowercase()),
                TextCase::Sentence => {
                    if sentence_start && c.is_alphabetic() {
                        push(&mut out, &mut c.to_uppercase());
                        sentence_start = false;
                    } else {
                        push(&mut out, &mut c.to_lowercase());
                        if c.is_alphanumeric() {
                            sentence_start = false;
                        }
                    }
                    if matches!(c, '.' | '!' | '?' | '\n') {
                        sentence_start = true;
                    }
                }
                TextCase::Original | TextCase::Unknown(_) => {
                    push(&mut out, &mut std::iter::once(c))
                }
            }
        }
        starts.push(count);
        (out, starts)
    }
}

impl ShapeKind {
    /// The figure's height over its width when it is given no height of
    /// its own: one for the figures drawn in a square, less for the ones
    /// that are wider than tall. A line has no height but its stroke's.
    pub fn natural_height(&self) -> f64 {
        match self {
            ShapeKind::Triangle => 0.866,
            ShapeKind::Parallelogram | ShapeKind::Trapezoid => 0.6,
            ShapeKind::Line | ShapeKind::Arrow => 0.0,
            ShapeKind::Square
            | ShapeKind::Circle
            | ShapeKind::Polygon
            | ShapeKind::Star
            | ShapeKind::Heart
            | ShapeKind::Unknown(_) => 1.0,
        }
    }

    /// Whether the figure is a line, with ends that wear heads.
    pub fn is_line(&self) -> bool {
        matches!(self, ShapeKind::Line | ShapeKind::Arrow)
    }
}

impl ShapeStyle {
    /// The figure's box, width and height as fractions of the frame's
    /// height: the height its own, or the kind's natural proportion of
    /// the width when it is zero. A line's height is its stroke's width.
    pub fn figure_box(&self) -> (f64, f64) {
        let width = self.width.max(0.0);
        let height = if self.kind.is_line() {
            self.stroke_width.max(0.0)
        } else if self.height > 0.0 {
            self.height
        } else {
            width * self.kind.natural_height()
        };
        (width, height)
    }

    /// What a line's start wears: its own, or nothing.
    pub fn start(&self) -> LineHead {
        self.start_head.clone().unwrap_or(LineHead::None)
    }

    /// What a line's end wears: its own, or the kind's - an arrowhead on
    /// an arrow, nothing on a line.
    pub fn end(&self) -> LineHead {
        match (&self.end_head, &self.kind) {
            (Some(head), _) => head.clone(),
            (None, ShapeKind::Arrow) => LineHead::Arrow,
            (None, _) => LineHead::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timed(text: &str) -> Vec<TimedWord> {
        word_spans(text)
            .into_iter()
            .enumerate()
            .map(|(index, (_, from, to))| TimedWord {
                start: index as f64,
                end: index as f64 + 0.5,
                from,
                to,
                keyword: false,
            })
            .collect()
    }

    #[test]
    fn an_edit_keeps_the_times_of_the_words_it_left_alone() {
        let old = "so we went home";
        let words = timed(old);
        let new = "so then we went  home!";
        let kept = realign_words(old, &words, new);
        // "so", "we" and "went" kept on their new characters; "home" is
        // "home!" now and lost its times; "then" never had any.
        let spans: Vec<(f64, &str)> = kept
            .iter()
            .map(|word| {
                let text: &str = &new[word.from as usize..word.to as usize];
                (word.start, text)
            })
            .collect();
        assert_eq!(spans, [(0.0, "so"), (1.0, "we"), (2.0, "went")]);
        assert_eq!(realign_words(old, &words, old), words, "unchanged");
        assert!(realign_words(old, &words, "").is_empty());
    }

    #[test]
    fn a_word_s_look_is_built_line_keyword_then_time() {
        let red = Color::rgb(255, 0, 0);
        let gold = Color::rgb(255, 214, 10);
        let grey = Color::rgb(128, 128, 128);
        let looks = WordLooks {
            spoken: WordLook {
                color: Some(gold),
                scale: Some(1.2),
                ..WordLook::default()
            },
            keyword: WordLook {
                color: Some(red),
                font_weight: Some(900.0),
                ..WordLook::default()
            },
            other_line: WordLook {
                color: Some(grey),
                opacity: Some(0.5),
                ..WordLook::default()
            },
            ..WordLooks::default()
        };
        let spoken_keyword = looks.resolve(WordTime::Spoken, true, false);
        assert_eq!(spoken_keyword.color, Some(gold), "spoken wins over keyword");
        assert_eq!(
            spoken_keyword.font_weight,
            Some(900.0),
            "the keyword's rest stays"
        );
        let away = looks.resolve(WordTime::Said, true, true);
        assert_eq!(away.color, Some(red), "the keyword over the other line");
        assert_eq!(away.opacity, Some(0.5));
        assert!(looks.resolve(WordTime::Upcoming, false, false).is_empty());
        assert!(!looks.is_plain() && WordLooks::default().is_plain());
    }

    #[test]
    fn a_variety_picks_the_same_colours_every_time_and_never_twice_in_a_row() {
        let colors = vec![
            Color::rgb(1, 0, 0),
            Color::rgb(2, 0, 0),
            Color::rgb(3, 0, 0),
        ];
        let sequence = WordVariety {
            colors: colors.clone(),
            order: VarietyOrder::Sequence,
        };
        let picks: Vec<usize> = (0..5).filter_map(|n| sequence.pick(n, None)).collect();
        assert_eq!(picks, [0, 1, 2, 0, 1]);
        let shuffle = WordVariety {
            colors,
            order: VarietyOrder::Shuffle,
        };
        let run = || {
            let mut before = None;
            (0..40)
                .map(|n| {
                    let pick = shuffle.pick(n, before).unwrap();
                    before = Some(pick);
                    pick
                })
                .collect::<Vec<usize>>()
        };
        let once = run();
        assert_eq!(once, run(), "the same every time");
        assert!(once.windows(2).all(|pair| pair[0] != pair[1]));
        assert!((0..3).all(|colour| once.contains(&colour)));
        assert!(
            WordVariety {
                colors: Vec::new(),
                order: VarietyOrder::Shuffle
            }
            .pick(0, None)
            .is_none()
        );
    }

    #[test]
    fn words_are_matched_in_order_and_by_characters() {
        let old = "é é b";
        let words = timed(old);
        let kept = realign_words(old, &words, "b é é");
        assert_eq!(kept.len(), 2, "the longest run in order: é é");
        assert_eq!((kept[0].from, kept[0].to), (2, 3));
        assert_eq!(kept[0].start, 0.0);
    }

    #[test]
    fn a_title_paints_in_its_case_and_its_runs_follow_the_characters() {
        let title = Title {
            content: "straße. hello".to_owned(),
            case: TextCase::Upper,
            runs: vec![TextRun {
                start: 8,
                end: 13,
                italic: Some(true),
                ..TextRun::default()
            }],
            ..Title::default()
        };
        let (words, runs) = title.display();
        assert_eq!(words, "STRASSE. HELLO");
        assert_eq!((runs[0].start, runs[0].end), (9, 14));
        let sentence = Title {
            content: "one. TWO! three".to_owned(),
            case: TextCase::Sentence,
            ..Title::default()
        };
        assert_eq!(sentence.display().0, "One. Two! Three");
    }

    #[test]
    fn a_shape_box_takes_its_kind_s_proportion_and_an_arrow_its_head() {
        let square = ShapeStyle::default();
        assert_eq!(square.figure_box(), (0.35, 0.35));
        let tall = ShapeStyle {
            height: 0.5,
            ..ShapeStyle::default()
        };
        assert_eq!(tall.figure_box(), (0.35, 0.5));
        let arrow = ShapeStyle {
            kind: ShapeKind::Arrow,
            ..ShapeStyle::default()
        };
        assert_eq!(arrow.end(), LineHead::Arrow);
        assert_eq!(arrow.start(), LineHead::None);
        assert_eq!(arrow.figure_box().1, arrow.stroke_width);
    }
}
