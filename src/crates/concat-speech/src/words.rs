// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Words heard, and the captions made of them.
//!
//! A [`Recogniser`] turns 16 kHz speech into [`Word`]s, each timed on its
//! own; [`captions`] lays them into captions, the same way whichever
//! recogniser heard them, in one of three [`Split`]s: short one-line
//! captions of a few words (the default), full two-line blocks, or a word
//! at a time. A caption ends where a sentence does or where the speaker
//! pauses, and otherwise where the split says it is full - never inside a
//! word.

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
/// Characters a caption line holds, about: what broadcast guidelines set
/// for a line read at speaking pace.
pub const LINE_CHARS: usize = 42;
/// Lines a caption holds.
pub const LINES: usize = 2;
/// Characters a short caption holds, about: a few words, read at a glance
/// over the middle of a phone's screen.
pub const SHORT_CHARS: usize = 32;
/// Seconds a short caption stays up at the most: a few words' worth.
pub const SHORT_SECONDS: f64 = 3.0;

/// How heard words are laid into captions.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum Split {
    /// One short line of a few words, about [`SHORT_CHARS`] and
    /// [`SHORT_SECONDS`] at the most, cut at a sentence's end or a pause
    /// first, then at a comma, never after a word that leans on the next
    /// ("the", "de", "und"), and as even as the cuts allow.
    #[default]
    Short,
    /// Up to [`LINES`] lines of about [`LINE_CHARS`] each, as full as they
    /// go and as even as that allows.
    TwoLines,
    /// Each word on its own.
    OneWord,
}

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

/// The captions `words` make, in order, laid out as `split` says. A
/// caption ends at a sentence's end or a pause of [`PAUSE`] or more, and a
/// run of speech longer than the split holds is cut between its words; in
/// [`Split::TwoLines`] its lines are joined with a line break. Each
/// caption keeps its words and runs from its first word's start; it ends
/// at its last word's end, or - short and one-word captions, which come
/// and go quickly - at the next caption's start when that is less than a
/// [`PAUSE`] later, so the screen does not blink empty between them.
pub fn captions(words: &[Word], split: Split) -> Vec<Segment> {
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
            match split {
                Split::TwoLines => lay_out(&phrase, &mut out),
                Split::Short => lay_short(&phrase, &mut out),
                Split::OneWord => out.extend(phrase.iter().map(|word| segment_of(&[word]))),
            }
            phrase.clear();
        }
    }
    if split != Split::TwoLines {
        for at in 1..out.len() {
            let next = out[at].start;
            let caption = &mut out[at - 1];
            if next > caption.end && next - caption.end < PAUSE {
                caption.end = next;
            }
        }
    }
    out
}

/// A caption of `words` on one line: from the first's start to the last's
/// end.
fn segment_of(words: &[&Word]) -> Segment {
    let start = words.first().map_or(0.0, |word| word.start);
    Segment {
        start,
        end: words.last().map_or(start, |word| word.end.max(start)),
        text: words
            .iter()
            .map(|word| word.text.trim())
            .collect::<Vec<_>>()
            .join(" "),
        words: words.iter().map(|word| (*word).clone()).collect(),
    }
}

/// What a cut costs a short caption that ends on a word leaning on the
/// next: more than any evenness can win back, so it is made only where no
/// other cut is.
const LEAN_COST: f64 = 1.0e6;
/// What a cut at a comma is worth: an uneven pair of captions cut there is
/// better than an even pair cut mid-clause, up to about five characters
/// against twenty-seven.
const CLAUSE_WORTH: f64 = 300.0;

/// One phrase as short captions: as few as hold it at [`SHORT_CHARS`] and
/// [`SHORT_SECONDS`] each (a word longer on its own is a caption to
/// itself), and of the ways to cut it into that many, the one with the
/// least cost: the sum of each caption's length squared - least when they
/// are even - less [`CLAUSE_WORTH`] for each cut at a comma, and
/// [`LEAN_COST`] more for each after a leaning word.
fn lay_short(phrase: &[&Word], out: &mut Vec<Segment>) {
    let n = phrase.len();
    if n == 0 {
        return;
    }
    let lengths: Vec<usize> = phrase.iter().map(|word| chars(word.text.trim())).collect();
    // best[j]: the fewest captions and least cost for the first j words,
    // and where the last of them starts.
    let mut best: Vec<Option<(usize, f64, usize)>> = vec![None; n + 1];
    best[0] = Some((0, 0.0, 0));
    for end in 1..=n {
        let mut length = 0;
        for start in (0..end).rev() {
            length += lengths[start] + usize::from(start + 1 < end);
            let seconds = phrase[end - 1].end - phrase[start].start;
            let one = end - start == 1;
            if !one && (length > SHORT_CHARS || seconds > SHORT_SECONDS) {
                break;
            }
            let Some((count, cost, _)) = best[start] else {
                continue;
            };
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
            let better = best[end].is_none_or(|(held_count, held_cost, _)| {
                (count + 1, cost) < (held_count, held_cost)
            });
            if better {
                best[end] = Some((count + 1, cost, start));
            }
        }
    }
    let mut cuts = Vec::new();
    let mut end = n;
    while end > 0 {
        let Some((_, _, start)) = best[end] else {
            break;
        };
        cuts.push(start..end);
        end = start;
    }
    for range in cuts.into_iter().rev() {
        out.push(segment_of(&phrase[range]));
    }
}

/// One phrase as captions of up to [`LINES`] lines each, never more of
/// them than filling each to the brim would take, and as even as that
/// allows: a sentence a little over one caption is two halves, not a full
/// caption and a word left over.
fn lay_out(phrase: &[&Word], out: &mut Vec<Segment>) {
    let fullest = groups(phrase, usize::MAX);
    let mut chosen = fullest.clone();
    if fullest.len() > 1 {
        let total = phrase.iter().map(|w| chars(w.text.trim())).sum::<usize>() + phrase.len() - 1;
        let mut budget = total.div_ceil(fullest.len());
        // A budget too tight for the words' lengths takes a caption more;
        // loosened until it does not, it ends at the fullest filling.
        while budget < total {
            let even = groups(phrase, budget);
            if even.len() <= fullest.len() {
                chosen = even;
                break;
            }
            budget += 2;
        }
    }
    for group in chosen {
        let words: Vec<Word> = group.iter().map(|word| (*word).clone()).collect();
        let (Some(first), Some(last)) = (words.first(), words.last()) else {
            continue;
        };
        out.push(Segment {
            start: first.start,
            end: last.end.max(first.start),
            text: lines_of(&group).join("\n"),
            words,
        });
    }
}

/// The phrase's words in captions, filled word by word: a caption ends
/// when its next word would not fit its [`LINES`] lines of [`LINE_CHARS`]
/// laid greedily, or would take it past `budget` characters.
fn groups<'a>(phrase: &[&'a Word], budget: usize) -> Vec<Vec<&'a Word>> {
    let mut out: Vec<Vec<&Word>> = Vec::new();
    let mut group: Vec<&Word> = Vec::new();
    let mut length = 0;
    for &word in phrase {
        let text = chars(word.text.trim());
        if !group.is_empty() {
            let mut trial = group.clone();
            trial.push(word);
            if greedy_lines(&trial).len() > LINES || length + 1 + text > budget {
                out.push(std::mem::take(&mut group));
                length = 0;
            }
        }
        length += if group.is_empty() { text } else { 1 + text };
        group.push(word);
    }
    if !group.is_empty() {
        out.push(group);
    }
    out
}

/// Words in lines of up to [`LINE_CHARS`], each line as full as it goes;
/// a word longer than a line has a line to itself.
fn greedy_lines(words: &[&Word]) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in words {
        let text = word.text.trim();
        match lines.last_mut() {
            Some(line) if chars(line) + 1 + chars(text) <= LINE_CHARS => {
                line.push(' ');
                line.push_str(text);
            }
            _ => lines.push(text.to_owned()),
        }
    }
    lines
}

/// A caption's lines: one when it fits, else two broken where the longer
/// of them is shortest - a caption's lines read best near equal - and
/// greedily when no break keeps both within a line.
fn lines_of(words: &[&Word]) -> Vec<String> {
    let greedy = greedy_lines(words);
    if greedy.len() != 2 {
        return greedy;
    }
    let texts: Vec<&str> = words.iter().map(|word| word.text.trim()).collect();
    (1..texts.len())
        .map(|at| (texts[..at].join(" "), texts[at..].join(" ")))
        .filter(|(top, bottom)| chars(top) <= LINE_CHARS && chars(bottom) <= LINE_CHARS)
        .min_by_key(|(top, bottom)| (chars(top).max(chars(bottom)), chars(bottom)))
        .map_or(greedy, |(top, bottom)| vec![top, bottom])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Words a third of a second apart, each a fifth long.
    fn said(text: &str) -> Vec<Word> {
        text.split_whitespace()
            .enumerate()
            .map(|(index, word)| Word {
                start: index as f64 * 0.3,
                end: index as f64 * 0.3 + 0.2,
                text: word.to_owned(),
                confidence: 1.0,
            })
            .collect()
    }

    #[test]
    fn a_sentence_end_ends_a_caption() {
        let captions = captions(&said("Hello there. How are you?"), Split::TwoLines);
        let texts: Vec<&str> = captions.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, ["Hello there.", "How are you?"]);
        assert_eq!(captions[0].start, 0.0);
        assert!((captions[0].end - 0.5).abs() < 1e-9);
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
        let texts: Vec<String> = captions(&words, Split::TwoLines)
            .into_iter()
            .map(|c| c.text)
            .collect();
        assert_eq!(texts, ["so then", "we went home"]);
    }

    #[test]
    fn a_short_gap_does_not() {
        let words = said("one two three");
        assert_eq!(captions(&words, Split::TwoLines).len(), 1);
    }

    #[test]
    fn long_speech_fills_two_lines_and_never_splits_a_word() {
        let text = "the quick brown fox jumps over the lazy dog while the \
                    cat watches from a comfortable windowsill and wonders \
                    why anyone would bother jumping over anything at all";
        let words = said(text);
        let captions = captions(&words, Split::TwoLines);
        assert!(captions.len() > 1);
        let mut heard = Vec::new();
        for caption in &captions {
            let lines: Vec<&str> = caption.text.split('\n').collect();
            assert!(lines.len() <= LINES, "{:?}", caption.text);
            for line in &lines {
                assert!(line.chars().count() <= LINE_CHARS, "{line:?}");
            }
            heard.extend(caption.text.split_whitespace().map(str::to_owned));
            assert_eq!(caption.start, caption.words[0].start);
            assert_eq!(caption.end, caption.words.last().unwrap().end);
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
        let captions = captions(&said(text), Split::TwoLines);
        assert_eq!(captions.len(), 2, "{captions:?}");
        let lengths: Vec<usize> = captions.iter().map(|c| c.text.chars().count()).collect();
        assert!(lengths[0].abs_diff(lengths[1]) < 20, "{lengths:?}");
    }

    #[test]
    fn two_lines_are_broken_near_the_middle() {
        let captions = captions(
            &said("one two three four five six seven eight nine ten eleven twelve"),
            Split::TwoLines,
        );
        assert_eq!(captions.len(), 1);
        let lines: Vec<&str> = captions[0].text.split('\n').collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].len().abs_diff(lines[1].len()) <= 8, "{lines:?}");
    }

    #[test]
    fn a_word_longer_than_a_line_has_a_line_to_itself() {
        let long = "x".repeat(60);
        let captions = captions(&said(&format!("a {long} b")), Split::TwoLines);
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
        let captions = captions(&said(text), Split::Short);
        assert!(captions.len() >= 4, "{:?}", texts(&captions));
        let mut heard = Vec::new();
        for caption in &captions {
            assert!(!caption.text.contains('\n'), "{:?}", caption.text);
            assert!(
                caption.text.chars().count() <= SHORT_CHARS,
                "{:?}",
                caption.text
            );
            assert!(caption.end - caption.start <= SHORT_SECONDS + PAUSE);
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
            Split::Short,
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
            Split::Short,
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
            let captions = captions(&said(text), Split::Short);
            assert!(captions.len() > 1, "{text}");
            for caption in &captions[..captions.len() - 1] {
                let last = caption.text.split_whitespace().last().unwrap();
                assert!(!leans(last), "{:?} ends on {last:?}", texts(&captions));
            }
        }
    }

    #[test]
    fn short_captions_run_on_over_a_breath_but_not_over_a_pause() {
        let breath = captions(&said("Hello there. How are you?"), Split::Short);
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
        let paused = captions(&words, Split::Short);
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
        let captions = captions(&words, Split::Short);
        assert!(captions.len() >= 2, "{:?}", texts(&captions));
        for caption in &captions {
            let span = caption.words.last().unwrap().end - caption.words[0].start;
            assert!(span <= SHORT_SECONDS, "{span}");
        }
    }

    #[test]
    fn one_word_captions_are_each_word() {
        let captions = captions(&said("one two. three"), Split::OneWord);
        assert_eq!(texts(&captions), ["one", "two.", "three"]);
        assert!(captions.iter().all(|c| c.words.len() == 1));
        assert!((captions[0].end - captions[1].start).abs() < 1e-9);
        assert!((captions[2].end - captions[2].words[0].end).abs() < 1e-9);
    }

    #[test]
    fn the_split_is_named_as_the_api_names_it() {
        let names: Vec<String> = [Split::Short, Split::TwoLines, Split::OneWord]
            .iter()
            .map(|split| serde_json::to_string(split).unwrap())
            .collect();
        assert_eq!(names, ["\"short\"", "\"twoLines\"", "\"oneWord\""]);
        assert_eq!(Split::default(), Split::Short);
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
        for split in [Split::Short, Split::TwoLines, Split::OneWord] {
            assert!(captions(&[], split).is_empty());
        }
    }
}
