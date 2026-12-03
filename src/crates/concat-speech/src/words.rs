// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Words heard, and the captions made of them.
//!
//! A [`Recogniser`] turns 16 kHz speech into [`Word`]s, each timed on its
//! own; [`captions`] lays them into caption lines, the same way whichever
//! recogniser heard them: a caption ends where a sentence does or where
//! the speaker pauses, and otherwise where its two lines are full - never
//! inside a word.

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

/// The captions `words` make, in order. A caption ends at a sentence's
/// end or a pause of [`PAUSE`] or more; a run of speech longer than that
/// is split where its [`LINES`] lines of about [`LINE_CHARS`] are full,
/// lines broken between words and joined with a line break. Each caption
/// keeps its words and runs from its first word's start to its last's
/// end.
pub fn captions(words: &[Word]) -> Vec<Segment> {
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
            lay_out(&phrase, &mut out);
            phrase.clear();
        }
    }
    out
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
        let captions = captions(&said("Hello there. How are you?"));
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
        let texts: Vec<String> = captions(&words).into_iter().map(|c| c.text).collect();
        assert_eq!(texts, ["so then", "we went home"]);
    }

    #[test]
    fn a_short_gap_does_not() {
        let words = said("one two three");
        assert_eq!(captions(&words).len(), 1);
    }

    #[test]
    fn long_speech_fills_two_lines_and_never_splits_a_word() {
        let text = "the quick brown fox jumps over the lazy dog while the \
                    cat watches from a comfortable windowsill and wonders \
                    why anyone would bother jumping over anything at all";
        let words = said(text);
        let captions = captions(&words);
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
        let captions = captions(&said(text));
        assert_eq!(captions.len(), 2, "{captions:?}");
        let lengths: Vec<usize> = captions.iter().map(|c| c.text.chars().count()).collect();
        assert!(lengths[0].abs_diff(lengths[1]) < 20, "{lengths:?}");
    }

    #[test]
    fn two_lines_are_broken_near_the_middle() {
        let captions = captions(&said(
            "one two three four five six seven eight nine ten eleven twelve",
        ));
        assert_eq!(captions.len(), 1);
        let lines: Vec<&str> = captions[0].text.split('\n').collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].len().abs_diff(lines[1].len()) <= 8, "{lines:?}");
    }

    #[test]
    fn a_word_longer_than_a_line_has_a_line_to_itself() {
        let long = "x".repeat(60);
        let captions = captions(&said(&format!("a {long} b")));
        assert_eq!(captions.len(), 2);
        assert_eq!(captions[0].text, format!("a\n{long}"));
        assert_eq!(captions[1].text, "b");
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
        assert!(captions(&[]).is_empty());
    }
}
