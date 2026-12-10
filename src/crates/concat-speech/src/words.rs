// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Words heard, and the captions made of them.
//!
//! A [`Recogniser`] turns 16 kHz speech into [`Word`]s, each timed on its
//! own; [`captions`] lays them into captions, the same way whichever
//! recogniser heard them, in a [`Layout`]: so many lines a screen, so many
//! characters and words a line. A caption ends where a sentence does or
//! where the speaker pauses, and otherwise where the layout says it is
//! full - never inside a word.

use std::sync::atomic::AtomicBool;

use concat_core::Halt;
use serde::{Deserialize, Serialize};

use crate::transcribe::Segment;

/// One word, as it was heard.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Word {
    /// Seconds from the start of what was heard.
    pub start: f64,
    /// Seconds from the start of what was heard.
    pub end: f64,
    /// The word, with the punctuation that follows it ("Hello,").
    pub text: String,
    /// How sure the recogniser was, `0..=1`.
    pub confidence: f32,
    /// A word that matters more than the rest, drawn in its caption's
    /// keyword look.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keyword: bool,
}

/// Something that hears words in speech.
pub trait Recogniser {
    /// The words in `pcm16k` (16 kHz mono), timed from its start. The
    /// language is a code from [`crate::transcribe::LANGUAGES`], or `None`
    /// for the recogniser to hear. `progress` is told the seconds of
    /// `pcm16k` heard so far, as they are; `cancel` stops the run at its
    /// next check with [`Halt::Cancelled`].
    fn recognise(
        &mut self,
        pcm16k: &[f32],
        language: Option<&str>,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f64),
    ) -> Result<Vec<Word>, Halt>;
}

/// A pause this long between two words ends a caption: the speaker has
/// stopped, and a caption that ran on over the gap would sit on screen
/// over silence.
pub const PAUSE: f64 = 0.4;

pub use concat_host::captions::Layout;

/// The words that lean on the word after them, by language: articles,
/// prepositions and conjunctions a short caption is never left ending on.
/// Every list is read whatever the language spoken - a caption knows the
/// words, not the language - so a word that is a whole thought in one of
/// these languages ("die", "am", "do", "no", "um" in English) is left out
/// of the others' lists.
const LEANING: &[(&str, &[&str])] = &[
    (
        "en",
        &[
            "a", "an", "the", "of", "to", "in", "on", "at", "for", "with", "from", "by", "and",
            "or", "but", "nor", "as", "into", "onto", "about", "my", "your", "our", "their", "his",
            "her", "its",
        ],
    ),
    (
        "es",
        &[
            "el", "la", "los", "las", "un", "una", "unos", "unas", "de", "del", "al", "en", "con",
            "por", "para", "y", "o", "que", "su", "sus", "mi", "mis", "lo",
        ],
    ),
    (
        "pt",
        &[
            "o", "os", "as", "uma", "de", "da", "dos", "das", "em", "na", "nos", "nas", "com",
            "por", "para", "e", "ou", "que", "ao", "aos",
        ],
    ),
    (
        "fr",
        &[
            "le", "les", "un", "une", "des", "du", "au", "aux", "à", "et", "ou", "pour", "par",
            "sur", "avec", "dans", "mon", "ma", "mes", "son", "sa", "ses", "ce", "cette",
        ],
    ),
    (
        "de",
        &[
            "der", "das", "den", "dem", "des", "ein", "eine", "einen", "einem", "einer", "und",
            "oder", "zu", "mit", "von", "im", "auf", "für", "bei", "aus", "nach", "vom", "zum",
            "zur",
        ],
    ),
    (
        "it",
        &[
            "il", "lo", "gli", "le", "uno", "di", "da", "con", "su", "per", "tra", "fra", "che",
            "del", "della", "al", "alla", "nel", "nella",
        ],
    ),
];

/// Whether `word` leans on the word after it: one of [`LEANING`]'s, as
/// said, with no punctuation after it.
fn leans(word: &str) -> bool {
    if !word.chars().all(char::is_alphabetic) {
        return false;
    }
    let word = word.to_lowercase();
    LEANING
        .iter()
        .any(|(_, words)| words.contains(&word.as_str()))
}

/// Whether `word` ends a clause: a comma, semicolon or colon after it,
/// Latin or CJK.
fn ends_clause(word: &str) -> bool {
    let trimmed = word.trim_end_matches(['"', '\'', '”', '’', ')', ']', '»']);
    trimmed.ends_with([',', ';', ':', '，', '、', '；', '：'])
}

/// Whether `word` ends a sentence: a full stop, a question or an
/// exclamation, in Latin or CJK punctuation, with any closing quote or
/// bracket after it.
fn ends_sentence(word: &str) -> bool {
    let trimmed = word.trim_end_matches(['"', '\'', '”', '’', ')', ']', '»', '」', '』']);
    trimmed.ends_with(['.', '!', '?', '…', '。', '！', '？'])
}

/// Characters of a line, as a reader counts them.
fn chars(text: &str) -> usize {
    text.chars().count()
}

/// The captions `words` make, in order, laid out as `layout` says. A
/// caption ends at a sentence's end or a pause of [`PAUSE`] or more, and a
/// run of speech longer than a screen holds is cut between its words; a
/// screen's lines are joined with a line break. Each caption keeps its
/// words and runs from its first word's start to its last word's end, or
/// to the next caption's start when that is less than a [`PAUSE`] later,
/// so the screen does not blink empty between them.
pub fn captions(words: &[Word], layout: Layout) -> Vec<Segment> {
    captions_with_limits(words, layout, 1, usize::MAX)
}

/// The words laid into captions with a soft minimum and a hard maximum
/// number of words per caption. Sentence ends, pauses and the layout's
/// line/time limits still take precedence over the minimum.
pub fn captions_with_limits(
    words: &[Word],
    layout: Layout,
    min_words: usize,
    max_words: usize,
) -> Vec<Segment> {
    let max_words = max_words.max(1);
    let min_words = min_words.max(1).min(max_words);
    let words: Vec<&Word> = words
        .iter()
        .filter(|word| !word.text.trim().is_empty())
        .collect();
    let mut out = Vec::new();
    // Phrases: the runs between sentence ends and pauses.
    let mut phrase: Vec<&Word> = Vec::new();
    for (index, word) in words.iter().enumerate() {
        phrase.push(word);
        let next = words.get(index + 1);
        let pause = next.is_some_and(|next| next.start - word.end >= PAUSE);
        if next.is_none() || pause || ends_sentence(word.text.trim()) {
            lay(&phrase, layout, min_words, max_words, &mut out);
            phrase.clear();
        }
    }
    // Keep the established behaviour: a caption stays up until the next
    // one when the gap is shorter than a pause, so the screen does not blink.
    for at in 1..out.len() {
        let next = out[at].start;
        let caption = &mut out[at - 1];
        if next > caption.end && next - caption.end < PAUSE {
            caption.end = next;
        }
    }
    out
}

/// What a cut costs that ends a screen, or a line, on a word leaning on
/// the next: more than any evenness can win back, so it is made only
/// where no other cut is.
const LEAN_COST: f64 = 1.0e6;
/// What a cut at a comma is worth: an uneven pair of captions cut there is
/// better than an even pair cut mid-clause, up to about five characters
/// against twenty-seven.
const CLAUSE_WORTH: f64 = 300.0;

/// The characters a line holds, the words it holds, and the lines a
/// screen holds, as counts.
struct Room {
    chars: usize,
    words: usize,
    lines: usize,
}

impl Room {
    fn of(layout: Layout) -> Room {
        Room {
            chars: (layout.chars_per_line as usize).max(1),
            words: layout
                .words_per_line
                .map_or(usize::MAX, |words| (words as usize).max(1)),
            lines: (layout.lines as usize).max(1),
        }
    }

    /// Whether `count` words, `chars` characters with their spaces, fit a
    /// line; a word alone always does.
    fn holds(&self, count: usize, chars: usize) -> bool {
        count == 1 || (count <= self.words && chars <= self.chars)
    }

    /// How many lines `lengths` take filled one after the other, each as
    /// full as it goes: the fewest they can take.
    fn lines_for(&self, lengths: &[usize]) -> usize {
        let mut lines = 0;
        let (mut count, mut chars) = (0, 0);
        for &length in lengths {
            if count > 0 && self.holds(count + 1, chars + 1 + length) {
                count += 1;
                chars += 1 + length;
            } else {
                lines += 1;
                count = 1;
                chars = length;
            }
        }
        lines
    }
}

/// One phrase as screens: as few as hold it at the layout's lines and
/// seconds each (a word too long on its own is a screen to itself), and
/// of the ways to cut it into that many, the one with the least cost: the
/// sum of each screen's length squared - least when they are even - less
/// [`CLAUSE_WORTH`] for each cut at a comma, and [`LEAN_COST`] more for
/// each after a leaning word. Each screen's lines are broken as evenly.
fn lay(
    phrase: &[&Word],
    layout: Layout,
    min_words: usize,
    max_words: usize,
    out: &mut Vec<Segment>,
) {
    let n = phrase.len();
    if n == 0 {
        return;
    }
    let room = Room::of(layout);
    let lengths: Vec<usize> = phrase.iter().map(|word| chars(word.text.trim())).collect();
    // Minimise the number of screens first, then the words each screen
    // falls short of the soft minimum, then the existing visual balance.
    let mut best: Vec<Option<(usize, usize, f64, usize)>> = vec![None; n + 1];
    best[0] = Some((0, 0, 0.0, 0));
    for end in 1..=n {
        let mut length = 0;
        for start in (0..end).rev() {
            length += lengths[start] + usize::from(start + 1 < end);
            let count_here = end - start;
            if count_here > max_words {
                break;
            }
            let seconds = phrase[end - 1].end - phrase[start].start;
            let one = count_here == 1;
            if !one
                && (seconds > layout.max_seconds
                    || room.lines_for(&lengths[start..end]) > room.lines)
            {
                break;
            }
            let Some((count, shortfall, cost, _)) = best[start] else {
                continue;
            };
            let shortfall = shortfall + min_words.saturating_sub(count_here);
            let mut cost = cost + (length * length) as f64;
            if end < n {
                let last = phrase[end - 1].text.trim();
                if leans(last) {
                    cost += LEAN_COST;
                }
                if ends_clause(last) {
                    cost -= CLAUSE_WORTH;
                }
            }
            let better = best[end].is_none_or(|(held_count, held_shortfall, held_cost, _)| {
                (count + 1, shortfall, cost) < (held_count, held_shortfall, held_cost)
            });
            if better {
                best[end] = Some((count + 1, shortfall, cost, start));
            }
        }
    }
    let mut cuts = Vec::new();
    let mut end = n;
    while end > 0 {
        let Some((_, _, _, start)) = best[end] else {
            break;
        };
        cuts.push(start..end);
        end = start;
    }
    for range in cuts.into_iter().rev() {
        let words = &phrase[range.clone()];
        let breaks = line_breaks(&lengths[range], words, &room);
        out.push(segment_of(words, &breaks));
    }
}

/// Where a screen's words break into lines, as the index of each line's
/// first word but the first: into as few lines as hold them, and of the
/// ways to break them into that many, the one with the least sum of the
/// lines' lengths squared - the most even - and never after a word that
/// leans on the next where another break holds.
fn line_breaks(lengths: &[usize], words: &[&Word], room: &Room) -> Vec<usize> {
    let n = lengths.len();
    let lines = room.lines_for(lengths);
    if lines <= 1 {
        return Vec::new();
    }
    // best[k][j]: the least cost of the first j words in k lines, and
    // where the last of those lines starts.
    let mut best: Vec<Vec<Option<(f64, usize)>>> = vec![vec![None; n + 1]; lines + 1];
    best[0][0] = Some((0.0, 0));
    for k in 1..=lines {
        for end in 1..=n {
            let mut length = 0;
            for start in (0..end).rev() {
                length += lengths[start] + usize::from(start + 1 < end);
                if !room.holds(end - start, length) {
                    break;
                }
                let Some((cost, _)) = best[k - 1][start] else {
                    continue;
                };
                let mut cost = cost + (length * length) as f64;
                if end < n && leans(words[end - 1].text.trim()) {
                    cost += LEAN_COST;
                }
                if best[k][end].is_none_or(|(held, _)| cost < held) {
                    best[k][end] = Some((cost, start));
                }
            }
        }
    }
    let mut breaks = Vec::new();
    let mut end = n;
    for k in (1..=lines).rev() {
        let Some((_, start)) = best[k][end] else {
            return Vec::new();
        };
        if start > 0 {
            breaks.push(start);
        }
        end = start;
    }
    breaks.reverse();
    breaks
}

/// A caption of `words`, a line break before each word `breaks` names:
/// from the first's start to the last's end.
fn segment_of(words: &[&Word], breaks: &[usize]) -> Segment {
    let start = words.first().map_or(0.0, |word| word.start);
    let mut text = String::new();
    for (index, word) in words.iter().enumerate() {
        if index > 0 {
            text.push(if breaks.contains(&index) { '\n' } else { ' ' });
        }
        text.push_str(word.text.trim());
    }
    Segment {
        start,
        end: words.last().map_or(start, |word| word.end.max(start)),
        text,
        words: words.iter().map(|word| (*word).clone()).collect(),
    }
}

// ── Where words begin ────────────────────────────────────────────────────

/// The furthest a word's start is moved on to where its speech begins:
/// further than this, the voice detector missed a quiet word, and the
/// recogniser's time stands.
const MOST_LATER: f64 = 0.40;
/// The least a word moved on is held before the next may start, and the
/// most of its own heard length it keeps.
const LEAST_HELD: f64 = 0.02;
const KEEP_MOVED: f64 = 0.12;

/// The words heard before a stretch of `speech` begins, in the quiet
/// before it, moved on to where it does. A recogniser marks a word when it
/// is sure of it, and after a pause it is sure early: measured on read
/// speech, the fast model lit a word after a pause 200 to 300 ms before
/// it was said - the caption ahead of the voice. The voice detector's
/// edges hold within a few hundredths of a second of the sound, in a
/// quiet room and under noise alike, where the loudness of the sound
/// itself does not: under noise the hush inside a word reads as a pause.
/// A word moved more than [`MOST_LATER`] keeps its time - the detector
/// missed it. A word moved on keeps up to [`KEEP_MOVED`] of its heard
/// length before the next starts; the one before never runs past it.
/// `speech` is in order, in the words' seconds; with none, nothing moves.
pub fn settle(words: &mut [Word], speech: &[(f64, f64)]) {
    let mut gap_from = f64::NEG_INFINITY;
    let mut index = 0;
    for &(from, to) in speech {
        while index < words.len() && words[index].start < gap_from {
            index += 1;
        }
        let mut floor = from;
        while index < words.len() && words[index].start < from {
            let word = &mut words[index];
            if from - word.start > MOST_LATER {
                index += 1;
                continue;
            }
            let held = (word.end - word.start).clamp(LEAST_HELD, KEEP_MOVED);
            word.start = floor;
            word.end = word.end.max(floor + held);
            floor += held;
            index += 1;
        }
        // A word heard early in the stretch is not pushed past one moved.
        while index < words.len() && words[index].start < floor {
            let word = &mut words[index];
            word.start = floor;
            word.end = word.end.max(floor + LEAST_HELD);
            floor += LEAST_HELD;
            index += 1;
        }
        gap_from = to;
    }
    for index in 1..words.len() {
        let next = words[index].start;
        let word = &mut words[index - 1];
        word.end = word.end.min(next).max(word.start);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heard(start: f64, end: f64) -> Word {
        Word {
            start,
            end,
            text: "word".into(),
            confidence: 1.0,
            keyword: false,
        }
    }

    /// Heard 0.3 s before its speech begins, a word starts with it, keeps
    /// some of its length, and the next early word starts after it; a word
    /// a second before any speech was missed by the detector and stays.
    #[test]
    fn a_word_heard_in_the_quiet_starts_where_the_speech_does() {
        let mut words = vec![
            heard(1.0, 1.4),
            heard(1.5, 1.9),
            heard(4.0, 4.24),
            heard(4.29, 4.5),
            heard(4.6, 4.9),
            heard(8.0, 8.3),
        ];
        settle(&mut words, &[(1.0, 2.0), (4.3, 5.0), (9.0, 10.0)]);
        let times: Vec<(f64, f64)> = words.iter().map(|w| (w.start, w.end)).collect();
        let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
        assert!(near(times[0].0, 1.0) && near(times[1].0, 1.5), "{times:?}");
        assert!(near(times[2].0, 4.3), "moved on to the speech: {times:?}");
        assert!(near(times[2].1, 4.42), "keeps its first 0.12 s: {times:?}");
        assert!(near(times[3].0, 4.42), "the next waits for it: {times:?}");
        assert!(near(times[4].0, 4.6), "{times:?}");
        assert!(
            near(times[5].0, 8.0),
            "too far before the speech: {times:?}"
        );
        assert!(words.windows(2).all(|pair| pair[0].end <= pair[1].start));
    }

    /// Words a third of a second apart, each a fifth long.
    fn said(text: &str) -> Vec<Word> {
        text.split_whitespace()
            .enumerate()
            .map(|(index, word)| Word {
                start: index as f64 * 0.3,
                end: index as f64 * 0.3 + 0.2,
                text: word.to_owned(),
                confidence: 1.0,
                keyword: false,
            })
            .collect()
    }

    #[test]
    fn a_sentence_end_ends_a_caption() {
        let captions = captions(&said("Hello there. How are you?"), Layout::TWO_LINES);
        let texts: Vec<&str> = captions.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, ["Hello there.", "How are you?"]);
        assert_eq!(captions[0].start, 0.0);
        // Up until the next, a breath later.
        assert!((captions[0].end - 0.6).abs() < 1e-9);
        assert!((captions[1].start - 0.6).abs() < 1e-9);
        assert_eq!(captions[1].words.len(), 3);
    }

    #[test]
    fn a_pause_ends_a_caption_even_mid_sentence() {
        let mut words = said("so then we went home");
        // A half-second gap after "then".
        for word in &mut words[2..] {
            word.start += 0.5;
            word.end += 0.5;
        }
        let texts: Vec<String> = captions(&words, Layout::TWO_LINES)
            .into_iter()
            .map(|c| c.text)
            .collect();
        assert_eq!(texts, ["so then", "we went home"]);
    }

    #[test]
    fn a_short_gap_does_not() {
        let words = said("one two three");
        assert_eq!(captions(&words, Layout::TWO_LINES).len(), 1);
    }

    #[test]
    fn long_speech_fills_two_lines_and_never_splits_a_word() {
        let text = "the quick brown fox jumps over the lazy dog while the \
                    cat watches from a comfortable windowsill and wonders \
                    why anyone would bother jumping over anything at all";
        let words = said(text);
        let captions = captions(&words, Layout::TWO_LINES);
        assert!(captions.len() > 1);
        let mut heard = Vec::new();
        for caption in &captions {
            let lines: Vec<&str> = caption.text.split('\n').collect();
            assert!(lines.len() <= 2, "{:?}", caption.text);
            for line in &lines {
                assert!(line.chars().count() <= 42, "{line:?}");
            }
            heard.extend(caption.text.split_whitespace().map(str::to_owned));
            assert_eq!(caption.start, caption.words[0].start);
            assert!(caption.end >= caption.words.last().unwrap().end);
        }
        let said: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
        assert_eq!(heard, said, "every word kept, whole, in order");
        // Full captions, not one line each.
        assert_eq!(captions[0].text.split('\n').count(), 2);
    }

    #[test]
    fn a_sentence_a_little_over_a_caption_is_split_evenly() {
        // 97 characters: one full caption would leave a word over.
        let text = "Today we are going to talk about editing video on a laptop \
                    that is not very powerful at all, honestly.";
        let captions = captions(&said(text), Layout::TWO_LINES);
        assert_eq!(captions.len(), 2, "{captions:?}");
        let lengths: Vec<usize> = captions.iter().map(|c| c.text.chars().count()).collect();
        assert!(lengths[0].abs_diff(lengths[1]) < 20, "{lengths:?}");
    }

    #[test]
    fn two_lines_are_broken_near_the_middle() {
        let captions = captions(
            &said("one two three four five six seven eight nine ten eleven twelve"),
            Layout::TWO_LINES,
        );
        assert_eq!(captions.len(), 1);
        let lines: Vec<&str> = captions[0].text.split('\n').collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].len().abs_diff(lines[1].len()) <= 8, "{lines:?}");
    }

    #[test]
    fn a_word_longer_than_a_line_has_a_line_to_itself() {
        let long = "x".repeat(60);
        let captions = captions(&said(&format!("a {long} b")), Layout::TWO_LINES);
        assert_eq!(captions.len(), 2);
        assert_eq!(captions[0].text, format!("a\n{long}"));
        assert_eq!(captions[1].text, "b");
    }

    fn texts(captions: &[Segment]) -> Vec<&str> {
        captions.iter().map(|c| c.text.as_str()).collect()
    }

    #[test]
    fn a_short_caption_is_one_line_of_a_few_words() {
        let text = "the quick brown fox jumps over the lazy dog while the \
                    cat watches from a comfortable windowsill and wonders \
                    why anyone would bother jumping over anything at all";
        let captions = captions(&said(text), Layout::SHORT);
        assert!(captions.len() >= 4, "{:?}", texts(&captions));
        let mut heard = Vec::new();
        for caption in &captions {
            assert!(!caption.text.contains('\n'), "{:?}", caption.text);
            assert!(caption.text.chars().count() <= 32, "{:?}", caption.text);
            assert!(caption.end - caption.start <= 3.0 + PAUSE);
            heard.extend(caption.text.split_whitespace().map(str::to_owned));
        }
        let said: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
        assert_eq!(heard, said, "every word kept, whole, in order");
    }

    #[test]
    fn a_short_caption_a_little_over_a_line_is_two_even_halves() {
        // 38 characters: a full caption and "fast" over would be uneven.
        let captions = captions(
            &said("I really want to edit my videos so fast"),
            Layout::SHORT,
        );
        assert_eq!(
            texts(&captions),
            ["I really want to edit", "my videos so fast"]
        );
    }

    #[test]
    fn a_short_caption_is_cut_at_a_comma_before_mid_clause() {
        let captions = captions(
            &said("Honestly, this laptop handles every edit"),
            Layout::SHORT,
        );
        assert_eq!(captions[0].text, "Honestly,", "{:?}", texts(&captions));
    }

    #[test]
    fn a_short_caption_never_ends_on_a_word_that_leans_on_the_next() {
        for text in [
            "we walked all the way down to the river by the old mill",
            "caminamos hasta el río para ver a los niños jugar juntos",
            "wir sind mit dem Auto zum Haus der Familie gefahren heute",
        ] {
            let captions = captions(&said(text), Layout::SHORT);
            assert!(captions.len() > 1, "{text}");
            for caption in &captions[..captions.len() - 1] {
                let last = caption.text.split_whitespace().last().unwrap();
                assert!(!leans(last), "{:?} ends on {last:?}", texts(&captions));
            }
        }
    }

    #[test]
    fn short_captions_run_on_over_a_breath_but_not_over_a_pause() {
        let breath = captions(&said("Hello there. How are you?"), Layout::SHORT);
        assert_eq!(texts(&breath), ["Hello there.", "How are you?"]);
        assert!(
            (breath[0].end - breath[1].start).abs() < 1e-9,
            "no blink between"
        );
        let mut words = said("so then we went home");
        for word in &mut words[2..] {
            word.start += 0.5;
            word.end += 0.5;
        }
        let paused = captions(&words, Layout::SHORT);
        assert_eq!(texts(&paused), ["so then", "we went home"]);
        assert!((paused[0].end - 0.5).abs() < 1e-9, "a pause shows as one");
    }

    #[test]
    fn slow_speech_is_cut_by_time_too() {
        let mut words = said("one two three four five six");
        for (index, word) in words.iter_mut().enumerate() {
            word.start = index as f64 * 0.9;
            word.end = word.start + 0.8;
        }
        let captions = captions(&words, Layout::SHORT);
        assert!(captions.len() >= 2, "{:?}", texts(&captions));
        for caption in &captions {
            let span = caption.words.last().unwrap().end - caption.words[0].start;
            assert!(span <= 3.0, "{span}");
        }
    }

    #[test]
    fn captions_honour_soft_minimum_and_hard_maximum_word_counts() {
        let layout = Layout {
            chars_per_line: 200,
            lines: 6,
            words_per_line: None,
            max_seconds: 30.0,
        };
        let words = said("one two three four five six seven");
        let captions = captions_with_limits(&words, layout, 2, 3);
        assert_eq!(captions.len(), 3, "{captions:?}");
        assert!(
            captions
                .iter()
                .all(|caption| (2..=3).contains(&caption.words.len())),
            "{captions:?}"
        );
        let heard: Vec<&str> = captions
            .iter()
            .flat_map(|caption| caption.text.split_whitespace())
            .collect();
        assert_eq!(
            heard,
            ["one", "two", "three", "four", "five", "six", "seven"]
        );
    }

    #[test]
    fn maximum_word_count_is_kept_when_the_minimum_cannot_be_met() {
        let layout = Layout {
            chars_per_line: 200,
            lines: 6,
            words_per_line: None,
            max_seconds: 30.0,
        };
        let captions = captions_with_limits(&said("one two three"), layout, 2, 2);
        assert!(captions.iter().all(|caption| caption.words.len() <= 2));
        assert_eq!(
            captions
                .iter()
                .map(|caption| caption.words.len())
                .collect::<Vec<_>>(),
            [2, 1]
        );
    }

    #[test]
    fn maximum_word_count_is_hard_even_when_the_minimum_is_higher() {
        let layout = Layout {
            chars_per_line: 200,
            lines: 6,
            words_per_line: None,
            max_seconds: 30.0,
        };
        let captions = captions_with_limits(&said("one two three four"), layout, 3, 2);
        assert_eq!(
            captions
                .iter()
                .map(|caption| caption.words.len())
                .collect::<Vec<_>>(),
            [2, 2]
        );
    }

    #[test]
    fn hard_maximum_is_honoured_across_a_long_phrase() {
        let layout = Layout {
            chars_per_line: 200,
            lines: 6,
            words_per_line: None,
            max_seconds: 30.0,
        };
        let captions =
            captions_with_limits(&said("one two three four five six seven"), layout, 1, 2);
        assert!(captions.iter().all(|caption| caption.words.len() <= 2));
        assert_eq!(captions.len(), 4, "{captions:?}");
    }

    #[test]
    fn one_word_layout_stays_one_word_when_the_minimum_is_higher() {
        let captions = captions_with_limits(&said("one two three"), Layout::ONE_WORD, 3, 3);
        assert_eq!(texts(&captions), ["one", "two", "three"]);
        assert!(captions.iter().all(|caption| caption.words.len() == 1));
    }

    #[test]
    fn one_word_captions_are_each_word() {
        let captions = captions(&said("one two. three"), Layout::ONE_WORD);
        assert_eq!(texts(&captions), ["one", "two.", "three"]);
        assert!(captions.iter().all(|c| c.words.len() == 1));
        assert!((captions[0].end - captions[1].start).abs() < 1e-9);
        assert!((captions[2].end - captions[2].words[0].end).abs() < 1e-9);
    }

    fn lines(caption: &Segment) -> Vec<&str> {
        caption.text.split('\n').collect()
    }

    #[test]
    fn a_short_line_two_to_a_screen_breaks_each_screen_evenly() {
        let layout = Layout {
            lines: 2,
            ..Layout::SHORT
        };
        let text = "the quick brown fox jumps over the lazy dog while the \
                    cat watches from a comfortable windowsill";
        let captions = captions(
            &said(text),
            Layout {
                max_seconds: 60.0,
                ..layout
            },
        );
        assert!(captions.len() >= 2, "{:?}", texts(&captions));
        let mut heard = Vec::new();
        for caption in &captions {
            let lines = lines(caption);
            assert!(lines.len() <= 2, "{:?}", caption.text);
            for line in &lines {
                assert!(line.chars().count() <= 32, "{line:?}");
            }
            heard.extend(caption.text.split_whitespace().map(str::to_owned));
        }
        let said: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
        assert_eq!(heard, said, "every word kept, whole, in order");
        let first = lines(&captions[0]);
        assert_eq!(first.len(), 2, "a full screen is two lines");
        assert!(first[0].len().abs_diff(first[1].len()) <= 8, "{first:?}");
        assert!(
            !leans(first[0].split(' ').next_back().unwrap()),
            "{first:?}"
        );
    }

    #[test]
    fn words_a_line_hold_a_screen_to_so_many_words() {
        let layout = Layout {
            words_per_line: Some(3),
            ..Layout::SHORT
        };
        let captions = captions(&said("one two three four five six seven"), layout);
        assert!(
            captions.iter().all(|c| c.words.len() <= 3),
            "{:?}",
            texts(&captions)
        );
        assert_eq!(captions.len(), 3);
        let two_lines = captions_in(
            "one two three four five six seven",
            Layout { lines: 2, ..layout },
        );
        assert_eq!(two_lines.len(), 2, "{:?}", texts(&two_lines));
        assert_eq!(two_lines[0].text, "one two\nthree four", "even lines");
    }

    fn captions_in(text: &str, layout: Layout) -> Vec<Segment> {
        captions(&said(text), layout)
    }

    #[test]
    fn a_layout_changed_keeps_what_it_is_not_told() {
        use concat_host::captions::LayoutChange;
        let changed = Layout::TWO_LINES.with(LayoutChange {
            lines: Some(1),
            words_per_line: Some(4),
            ..LayoutChange::default()
        });
        assert_eq!(changed.chars_per_line, 42);
        assert_eq!((changed.lines, changed.words_per_line), (1, Some(4)));
        assert_eq!(changed.max_seconds, Layout::TWO_LINES.max_seconds);
        let one = Layout::SHORT.with(LayoutChange::of(Layout::ONE_WORD));
        assert_eq!(one, Layout::ONE_WORD);
        let any = Layout::ONE_WORD.with(LayoutChange {
            words_per_line: Some(0),
            ..LayoutChange::default()
        });
        assert_eq!(any.words_per_line, None, "zero is as many as fit");
    }

    #[test]
    fn closing_quotes_and_cjk_stops_end_sentences() {
        assert!(ends_sentence("said.\""));
        assert!(ends_sentence("好。"));
        assert!(ends_sentence("why?)"));
        assert!(!ends_sentence("Mr"));
        assert!(!ends_sentence("well,"));
    }

    #[test]
    fn no_words_no_captions() {
        for layout in [Layout::SHORT, Layout::TWO_LINES, Layout::ONE_WORD] {
            assert!(captions(&[], layout).is_empty());
        }
    }
}
