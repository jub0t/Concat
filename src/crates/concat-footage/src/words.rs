// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! What is said in a file, word by word, and how a word is cut out of it.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use concat_core::Halt;
use concat_host::dirs::AppDirs;
use concat_speech::transcribe::Segment;
pub use concat_speech::words::Word;
use serde::{Deserialize, Serialize};

use crate::sound::{LEVELS, Sound};
use crate::store::{Fact, Key, Store};

/// Stretches asked for this close together are heard as one: a word over
/// the cut between two clips is then heard whole, and a model is given
/// enough sound to understand.
const NEARBY: f64 = 8.0;
/// How far past a stretch asked for the hearing may reach, for a quiet
/// moment to begin and end in.
const REACH: f64 = 2.0;

/// The words of a file, as far as it was listened to.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Said {
    /// Where it was listened to: stretches in seconds, in order, apart.
    /// No words in one means nobody spoke there.
    pub heard: Vec<(f64, f64)>,
    /// The words, in order, in the file's seconds.
    pub words: Vec<Word>,
    /// Whether a word's times can be cut by to a few hundredths of a
    /// second. Some recognisers time a line well and guess inside it.
    pub exact: bool,
}

impl Fact for Said {
    const KIND: &'static str = "said";
    const VERSION: u32 = 1;
}

/// What hears words: the recogniser's name, the language it is told, and
/// the listening, given the second to start at and how many to hear.
pub struct Listener<'a> {
    /// The model: another one's words are another fact.
    pub model: &'a str,
    /// The language's code; `None` for the recogniser to tell.
    pub language: Option<&'a str>,
    /// See [`Said::exact`].
    pub exact: bool,
    /// Hears a stretch. Times come back from its start.
    #[allow(clippy::type_complexity)]
    pub listen: &'a mut dyn FnMut(f64, f64) -> Result<Vec<Segment>, Halt>,
}

impl Said {
    /// The words known of a file without listening: what the store has.
    pub fn known(
        dirs: &AppDirs,
        path: &Path,
        stream: Option<u32>,
        model: &str,
        language: Option<&str>,
    ) -> Option<Said> {
        Store::open(dirs).get(&Key::of(path).ok()?, &which(stream, model, language))
    }

    /// The words of a file over `wanted`, listening only to what was not
    /// listened to before. What is heard is kept stretch by stretch, so a
    /// run stopped half way has its half.
    pub fn of(
        dirs: &AppDirs,
        path: &Path,
        stream: Option<u32>,
        sound: &Sound,
        wanted: &[(f64, f64)],
        listener: &mut Listener<'_>,
        cancel: &AtomicBool,
    ) -> Result<Said, Halt> {
        let store = Store::open(dirs);
        let key = Key::of(path)?;
        let which = which(stream, listener.model, listener.language);
        let mut said: Said = store.get(&key, &which).unwrap_or_default();
        said.exact = listener.exact;
        for (from, to) in said.missing(wanted, sound) {
            if cancel.load(Ordering::Relaxed) {
                return Err(Halt::Cancelled);
            }
            // A model is asked about nothing but speech: given silence, it
            // makes words up.
            let spoken = sound.speech.iter().any(|s| s.0 < to && s.1 > from);
            let words = if spoken {
                (listener.listen)(from, to - from)?
                    .into_iter()
                    .flat_map(|segment| segment.words)
                    .map(|word| {
                        let start = word.start + from;
                        Word {
                            start,
                            end: sound.said_until(start, word.end + from),
                            ..word
                        }
                    })
                    .collect()
            } else {
                Vec::new()
            };
            said.add((from, to), sound.settled(words));
            store.put(&key, &which, &said);
        }
        Ok(said)
    }

    /// How many seconds of `wanted` were not listened to yet: none once
    /// every stretch of it somebody speaks in was.
    pub fn left(&self, wanted: &[(f64, f64)], sound: &Sound) -> f64 {
        self.missing(wanted, sound)
            .into_iter()
            .filter(|(from, to)| sound.speech.iter().any(|s| s.0 < *to && s.1 > *from))
            .map(|(from, to)| to - from)
            .sum()
    }

    /// The stretches of `wanted` not listened to yet, each begun and ended
    /// in a quiet moment.
    fn missing(&self, wanted: &[(f64, f64)], sound: &Sound) -> Vec<(f64, f64)> {
        let mut wanted: Vec<(f64, f64)> = wanted
            .iter()
            .map(|(from, to)| (from.max(0.0), to.min(sound.seconds)))
            .filter(|(from, to)| from < to)
            .collect();
        wanted.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut out: Vec<(f64, f64)> = Vec::new();
        for (mut from, to) in wanted {
            // Around what was heard before.
            let mut left = Vec::new();
            for (start, end) in &self.heard {
                if *end <= from || *start >= to {
                    continue;
                }
                if *start > from {
                    left.push((from, *start));
                }
                from = from.max(*end);
            }
            if from < to {
                left.push((from, to));
            }
            for (from, to) in left {
                // A sliver with nobody speaking in it is as good as heard.
                if !sound
                    .speech
                    .iter()
                    .any(|s| s.0 < to - 0.05 && s.1 > from + 0.05)
                {
                    continue;
                }
                let (floor, ceiling) = self.room((from + to) / 2.0, sound.seconds);
                let from = sound.quiet_before(from, REACH).max(floor);
                let to = sound.quiet_after(to, REACH).min(ceiling);
                match out.last_mut() {
                    Some(last) if from - last.1 < NEARBY && floor <= last.0 => {
                        last.1 = last.1.max(to);
                    }
                    _ => out.push((from, to)),
                }
            }
        }
        out
    }

    /// How far a listening around `at` may reach without hearing again
    /// what was heard.
    fn room(&self, at: f64, seconds: f64) -> (f64, f64) {
        let before = self.heard.iter().rev().find(|h| h.1 <= at);
        let after = self.heard.iter().find(|h| h.0 >= at);
        (before.map_or(0.0, |h| h.1), after.map_or(seconds, |h| h.0))
    }

    /// Adds what a listening heard.
    fn add(&mut self, over: (f64, f64), words: Vec<Word>) {
        let middle = |word: &Word| (word.start + word.end) / 2.0;
        self.words
            .retain(|word| middle(word) < over.0 || middle(word) >= over.1);
        self.words.extend(words);
        self.words.sort_by(|a, b| a.start.total_cmp(&b.start));
        self.heard.push(over);
        self.heard.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut joined: Vec<(f64, f64)> = Vec::with_capacity(self.heard.len());
        for (from, to) in self.heard.drain(..) {
            match joined.last_mut() {
                Some(last) if from <= last.1 + 1e-6 => last.1 = last.1.max(to),
                _ => joined.push((from, to)),
            }
        }
        self.heard = joined;
    }

    /// When the word at `index` has been said: as it was heard, and no
    /// sooner than it takes to say, but for the word after it.
    pub fn until(&self, index: usize) -> f64 {
        let word = &self.words[index];
        let said = word.end.max(word.start + takes(word));
        self.words
            .get(index + 1)
            .map_or(word.end, |next| said.min(next.start))
            .max(word.end)
    }

    /// The seconds to cut to take the words `gone` out, by index: each run
    /// of them one stretch, reaching into the quiet either side so that
    /// what is left sounds said in one breath.
    pub fn without(&self, gone: &[usize], sound: &Sound) -> Vec<(f64, f64)> {
        let mut gone: Vec<usize> = gone
            .iter()
            .copied()
            .filter(|index| *index < self.words.len())
            .collect();
        gone.sort_unstable();
        gone.dedup();
        gone.chunk_by(|a, b| a + 1 == *b)
            .filter_map(|run| {
                let (first, last) = (*run.first()?, *run.last()?);
                let before = first.checked_sub(1).map(|index| self.until(index));
                let after = self.words.get(last + 1).map(|word| word.start);
                Some(around(
                    sound,
                    before,
                    (self.words[first].start, self.until(last)),
                    after,
                ))
            })
            .filter(|(from, to)| from < to)
            .collect()
    }
}

/// The time a word takes to say, at the least likely pace to be slower: a
/// recogniser knows when a word begins and guesses when it ends, and what
/// is left of a word cut short is not a sound of its own. A figure says
/// more than it is written with: "$10,000" is three words.
fn takes(word: &Word) -> f64 {
    word.text
        .chars()
        .map(|c| match c {
            '0'..='9' => 0.2,
            '$' | '€' | '£' | '%' => 0.3,
            c if c.is_alphabetic() => 0.09,
            _ => 0.0,
        })
        .sum()
}

/// How far a word may be timed from the speech it was said in.
const ASTRAY: f64 = 1.0;
/// The longest pause left where something was cut out.
const BREATH: f64 = 0.4;
/// How far from the place worked out a cut may move to a quieter one.
const SHIFT: f64 = 0.04;

/// What to cut to take out the sound of `(from, to)` between a word that
/// ends at `before` and one that starts at `after`. There was a pause
/// before it and one after; what is left is one pause as long as the
/// longer of the two, up to [`BREATH`], so the words that now follow one
/// another sound as if they always did. The cut falls where it is
/// quietest.
pub(crate) fn around(
    sound: &Sound,
    before: Option<f64>,
    (from, to): (f64, f64),
    after: Option<f64>,
) -> (f64, f64) {
    let quiet_before = before.map_or(0.0, |end| (from - end).max(0.0));
    let quiet_after = after.map_or(0.0, |start| (start - to).max(0.0));
    let kept = quiet_before.max(quiet_after).min(BREATH);
    let share = kept / (quiet_before + quiet_after).max(1e-9);
    let left = before.map_or(0.0, |_| from - quiet_before * (1.0 - share));
    let right = after.map_or(sound.seconds, |_| to + quiet_after * (1.0 - share));
    let left = match before {
        Some(_) => sound.quietest(left, SHIFT).min(from),
        None => left,
    };
    let right = match after {
        Some(_) => sound.quietest(right, SHIFT).max(to),
        None => right,
    };
    (left, right)
}

impl Sound {
    /// The quietest moment within `reach` of `at`, the nearest of those
    /// that are equally quiet.
    pub(crate) fn quietest(&self, at: f64, reach: f64) -> f64 {
        let step = 1.0 / LEVELS as f64;
        let steps = (reach / step).round() as i64;
        let level = |offset: i64| {
            let index = ((at + offset as f64 * step) * LEVELS as f64).round();
            self.levels
                .get(index.max(0.0) as usize)
                .copied()
                .unwrap_or(crate::sound::SILENT)
        };
        let best = (-steps..=steps)
            .min_by_key(|offset| (level(*offset), offset.abs()))
            .unwrap_or(0);
        (at + best as f64 * step).clamp(0.0, self.seconds.max(at))
    }

    /// When a word that starts at `start` and is said to last until `end`
    /// ends: no later than the speech it is in. Recognisers let a
    /// sentence's last word run on into the pause after it.
    fn said_until(&self, start: f64, end: f64) -> f64 {
        self.speech
            .iter()
            .find(|s| s.0 - 0.05 <= start && s.1 > start + 0.05)
            .map_or(end, |s| end.min(s.1))
    }

    /// The words, none of them where nothing is heard. A recogniser hears a
    /// word and times it a little off: "it." after the voice has stopped, or
    /// a sentence's first word before it begins. Left there, the pause
    /// beside it would take the word along.
    fn settled(&self, mut words: Vec<Word>) -> Vec<Word> {
        let Some(level) = self.speech_level() else {
            return words;
        };
        let quiet = i32::from(level) - crate::pauses::UNDER;
        for index in 0..words.len() {
            let word = &words[index];
            let middle = (word.start + word.end) / 2.0;
            let after = self.speech.partition_point(|s| s.1 <= middle);
            let next = self.speech.get(after);
            // In speech, or in a sound the detector did not take for it.
            if next.is_some_and(|s| s.0 <= middle)
                || self
                    .levels_in(word.start, word.end)
                    .iter()
                    .any(|level| i32::from(*level) > quiet)
                    && !self
                        .speech
                        .iter()
                        .any(|s| s.0 < word.end && s.1 > word.start)
            {
                continue;
            }
            let last = after.checked_sub(1).map(|index| self.speech[index]);
            let back = last.map_or(f64::INFINITY, |s| (word.start - s.1).max(0.0));
            let on = next.map_or(f64::INFINITY, |s| (s.0 - word.end).max(0.0));
            let long = takes(word).clamp(0.1, 0.5);
            if back.min(on) > ASTRAY {
                continue;
            }
            if let Some(speech) = last.filter(|_| back <= on) {
                // The end of what was said, shared with the word before it.
                let floor = index
                    .checked_sub(1)
                    .map_or(speech.0, |before| words[before].start)
                    .max(speech.0);
                let start = (speech.1 - long).max((floor + speech.1) / 2.0);
                if let Some(before) = index.checked_sub(1) {
                    let before = &mut words[before];
                    before.end = before.end.min(start);
                }
                words[index].start = start;
                words[index].end = speech.1;
            } else if let Some(speech) = next {
                let ceiling = words
                    .get(index + 1)
                    .map_or(speech.1, |next| next.end)
                    .min(speech.1);
                let end = (speech.0 + long).min((speech.0 + ceiling.max(speech.0)) / 2.0);
                if let Some(next) = words.get_mut(index + 1) {
                    next.start = next.start.max(end).min(next.end);
                }
                words[index].start = speech.0;
                words[index].end = end;
            }
        }
        words
    }

    /// The nearest moment at or before `at` when nobody speaks, no more
    /// than `reach` back.
    fn quiet_before(&self, at: f64, reach: f64) -> f64 {
        match self.speech.iter().find(|s| s.0 < at && s.1 > at) {
            Some(speech) => (speech.0 - 0.05).max(at - reach).max(0.0),
            None => at,
        }
    }

    /// The nearest moment at or after `at` when nobody speaks, no more
    /// than `reach` on.
    fn quiet_after(&self, at: f64, reach: f64) -> f64 {
        match self.speech.iter().find(|s| s.0 < at && s.1 > at) {
            Some(speech) => (speech.1 + 0.05).min(at + reach).min(self.seconds),
            None => at,
        }
    }
}

/// Which words: the sound stream, the model, and the language it was told.
fn which(stream: Option<u32>, model: &str, language: Option<&str>) -> String {
    format!(
        "{}-{model}-{}",
        stream.unwrap_or(0),
        language.filter(|l| !l.is_empty()).unwrap_or("auto")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn word(start: f64, end: f64, text: &str) -> Word {
        Word {
            start,
            end,
            text: text.into(),
            confidence: 1.0,
            keyword: false,
        }
    }

    /// Talk all through, but for a breath every five seconds.
    fn talk(seconds: f64) -> Sound {
        let speech = (0..(seconds / 5.0) as usize)
            .map(|k| (k as f64 * 5.0, k as f64 * 5.0 + 4.5))
            .collect();
        Sound {
            seconds,
            levels: vec![-20; (seconds * LEVELS as f64) as usize],
            speech,
        }
    }

    #[test]
    fn only_what_was_not_heard_is_listened_to() {
        let sound = talk(100.0);
        let mut said = Said::default();
        let first = said.missing(&[(12.0, 16.0)], &sound);
        assert_eq!(
            first,
            vec![(10.0, 18.0)],
            "from a breath, and as far as it may"
        );
        said.add(first[0], vec![word(12.0, 12.4, "one")]);
        assert_eq!(said.missing(&[(12.0, 16.0)], &sound), vec![]);
        let more = said.missing(&[(12.0, 30.0)], &sound);
        assert_eq!(more, vec![(18.0, 30.0)]);
        said.add(more[0], vec![word(20.0, 20.4, "two")]);
        assert_eq!(said.heard, vec![(10.0, 30.0)]);
        assert_eq!(said.words.len(), 2);
    }

    #[test]
    fn pieces_near_one_another_are_heard_as_one() {
        let sound = talk(100.0);
        let said = Said::default();
        let found = said.missing(&[(20.0, 22.0), (23.0, 24.0), (60.0, 61.0)], &sound);
        assert_eq!(found.len(), 2, "{found:?}");
    }

    #[test]
    fn a_sentences_last_word_ends_with_the_speech() {
        let sound = talk(10.0);
        assert_eq!(sound.said_until(4.0, 5.4), 4.5);
        assert_eq!(sound.said_until(1.0, 1.4), 1.4);
        assert_eq!(sound.said_until(4.7, 4.9), 4.9, "in no speech");
    }

    #[test]
    fn a_word_timed_into_a_pause_goes_back_to_its_speech() {
        let mut sound = talk(10.0);
        sound.levels[450..500].fill(-60);
        let words = vec![
            word(3.8, 4.5, "keep"),
            word(4.55, 4.9, "it."),
            word(5.0, 5.3, "He"),
        ];
        let settled = sound.settled(words.clone());
        assert_eq!(settled[1].end, 4.5);
        assert!(settled[0].end <= settled[1].start && settled[0].start < settled[0].end);
        assert_eq!(settled[2], words[2]);
        // Timed early, before the voice begins.
        let settled = sound.settled(vec![word(4.7, 4.95, "He"), word(5.1, 5.6, "hands")]);
        assert_eq!(settled[0].start, 5.0);
        assert!(settled[0].end <= settled[1].start);
        // A sound the detector missed is where it was heard.
        sound.levels[455..490].fill(-20);
        assert_eq!(sound.settled(words.clone()), words);
    }

    #[test]
    fn a_word_goes_with_the_quiet_around_it() {
        let mut sound = talk(10.0);
        sound.levels.fill(-60);
        let said = Said {
            heard: vec![(0.0, 10.0)],
            exact: true,
            words: vec![
                word(1.0, 1.4, "we"),
                word(2.4, 2.8, "um"),
                word(3.8, 4.0, "go"),
                word(4.05, 4.3, "no"),
                word(4.35, 4.6, "then"),
            ],
        };
        let near = |found: &[(f64, f64)], want: &[(f64, f64)]| {
            assert_eq!(found.len(), want.len(), "{found:?}");
            for (a, b) in found.iter().zip(want) {
                assert!(
                    (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6,
                    "{found:?}"
                );
            }
        };
        // A second of quiet on each side: one short pause is left.
        near(&said.without(&[1], &sound), &[(1.6, 3.6)]);
        // Words run together: they follow one another as closely.
        near(&said.without(&[3], &sound), &[(4.025, 4.325)]);
        // A run is one cut, and the last word takes the rest with it.
        near(&said.without(&[4, 3, 9], &sound), &[(4.05, 10.0)]);
        // The first takes what came before it.
        near(&said.without(&[0], &sound), &[(0.0, 2.0)]);
    }
}
