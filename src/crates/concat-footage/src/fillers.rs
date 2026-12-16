// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! What somebody said and did not mean to: "um", a word said twice, a
//! sound between words that is no word.
//!
//! A recogniser is trained to write down what was meant, and quietly
//! leaves most of these out, so a list of words finds few of them. The
//! voice detector heard them all the same: somebody spoke there, and no
//! word was written. Both are looked at here.

use crate::sound::Sound;
use crate::words::{Said, Word, around};

/// Why something is thought a filler.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// "um", "uh": never meant.
    Hesitation,
    /// The same word, or words, said again at once.
    Repeat,
    /// "you know", "like": a habit, but a meaning too. Offered, and left
    /// to the person.
    Phrase,
}

/// One filler.
#[derive(Clone, Debug, PartialEq)]
pub struct Filler {
    /// Why.
    pub kind: Kind,
    /// Which words it is, by index; empty for a sound no word was written
    /// for.
    pub words: std::ops::Range<usize>,
    /// What to cut, in the file's seconds.
    pub cut: (f64, f64),
}

/// Sounds of thinking, as recognisers spell them, whatever the language.
/// Only spellings that are no word in any language Concat hears: "er" is
/// German for "he", "eh" is Spanish and a word in Canada, "a" is a word.
const HESITATIONS: [&str; 22] = [
    "um", "umm", "ummm", "uh", "uhh", "uhhh", "uhm", "uhmm", "erm", "ehm", "ähm", "äh", "öhm",
    "euh", "hm", "hmm", "hmmm", "mm", "mmm", "mhm", "ээ", "эм",
];

/// Phrases said from habit, by language.
const PHRASES: [(&str, &[&str]); 6] = [
    (
        "en",
        &[
            "you know",
            "i mean",
            "kind of",
            "sort of",
            "basically",
            "literally",
            "like",
        ],
    ),
    ("es", &["o sea", "es decir", "bueno", "pues", "este"]),
    ("fr", &["du coup", "en fait", "genre", "voilà", "quoi"]),
    ("de", &["sozusagen", "halt", "quasi", "irgendwie"]),
    ("pt", &["tipo", "né", "quer dizer"]),
    ("it", &["cioè", "praticamente", "diciamo"]),
];

/// A sound no word was written for is a filler between these lengths:
/// under, it is the edge of a word; over, the recogniser missed a
/// sentence, and cutting that would lose what was said.
const UNSPOKEN: (f64, f64) = (0.3, 1.2);
/// A repeat is said at once: after a pause this long it is meant.
const AT_ONCE: f64 = 0.8;

/// A word as it is compared: lower case, no punctuation round it.
fn plain(word: &Word) -> String {
    word.text
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
}

/// The fillers of what was said, in order. `language` is the code it was
/// said in, English when nobody says.
pub fn find(said: &Said, sound: &Sound, language: Option<&str>) -> Vec<Filler> {
    let plain: Vec<String> = said.words.iter().map(plain).collect();
    let mut taken = vec![false; plain.len()];
    let mut out = Vec::new();

    for (index, text) in plain.iter().enumerate() {
        if HESITATIONS.contains(&text.as_str()) {
            taken[index] = true;
            out.push((Kind::Hesitation, index..index + 1));
        }
    }
    // What is left, as if the hesitations were not there: "the um the".
    let spoken: Vec<usize> = (0..plain.len()).filter(|index| !taken[*index]).collect();
    let mut at = 0;
    while at < spoken.len() {
        let again = (1..=3).rev().find(|length| {
            let (Some(first), Some(second)) = (
                spoken.get(at..at + length),
                spoken.get(at + length..at + 2 * length),
            ) else {
                return false;
            };
            let gap = said.words[second[0]].start - said.words[first[length - 1]].end;
            let same = first
                .iter()
                .zip(second)
                .all(|(a, b)| !plain[*a].is_empty() && plain[*a] == plain[*b]);
            // "very very" and "no, no" are meant; "ha ha" is a laugh. A
            // comma or a stop between says the speaker meant both.
            let meant = said.words[first[length - 1]]
                .text
                .ends_with([',', '.', '!', '?', ';', ':', '…']);
            same && !meant && gap < AT_ONCE && !(*length == 1 && doubled(&plain[first[0]]))
        });
        match again {
            Some(length) => {
                // The first saying goes: the second is the one carried on.
                let (first, last) = (spoken[at], spoken[at + length - 1]);
                taken[first..=last].fill(true);
                out.push((Kind::Repeat, first..last + 1));
                at += length;
            }
            None => at += 1,
        }
    }
    let language = language.filter(|l| !l.is_empty()).unwrap_or("en");
    let phrases = PHRASES
        .iter()
        .find(|(code, _)| *code == language)
        .map_or(&[][..], |(_, phrases)| *phrases);
    let mut at = 0;
    while at < plain.len() {
        let found = phrases.iter().find_map(|phrase| {
            let parts: Vec<&str> = phrase.split(' ').collect();
            let end = at + parts.len();
            let here = end <= plain.len()
                && plain[at..end].iter().zip(&parts).all(|(a, b)| a == b)
                && !taken[at..end].contains(&true);
            (here && set_apart(said, at, end)).then_some(end)
        });
        match found {
            Some(end) => {
                taken[at..end].fill(true);
                out.push((Kind::Phrase, at..end));
                at = end;
            }
            None => at += 1,
        }
    }

    let mut found: Vec<Filler> = out
        .into_iter()
        .filter_map(|(kind, words)| {
            let gone: Vec<usize> = words.clone().collect();
            let cut = *said.without(&gone, sound).first()?;
            Some(Filler { kind, words, cut })
        })
        .collect();
    if said.exact {
        found.extend(unwritten(said, sound));
    }
    found.sort_by(|a, b| a.cut.0.total_cmp(&b.cut.0));
    found
}

/// Words that are said twice on purpose.
fn doubled(word: &str) -> bool {
    [
        "very", "really", "no", "yes", "so", "ha", "bye", "now", "many", "much", "had", "that",
    ]
    .contains(&word)
}

/// Whether a phrase stands by itself: a comma or a pause on a side says it
/// carries no meaning of its own. "It is, like, big" against "I like it".
fn set_apart(said: &Said, from: usize, to: usize) -> bool {
    let pause = |before: Option<&Word>, after: Option<&Word>| match (before, after) {
        (Some(before), Some(after)) => {
            before.text.ends_with([',', '.', '!', '?', ';']) || after.start - before.end > 0.25
        }
        _ => true,
    };
    let before = from.checked_sub(1).and_then(|index| said.words.get(index));
    pause(before, said.words.get(from)) && pause(said.words.get(to - 1), said.words.get(to))
}

/// Sounds made by somebody speaking that no word was written for.
fn unwritten(said: &Said, sound: &Sound) -> Vec<Filler> {
    let mut out = Vec::new();
    for &(from, to) in &sound.speech {
        // Only where it was listened to: elsewhere no word means nothing.
        if !said.heard.iter().any(|h| h.0 <= from && h.1 >= to) {
            continue;
        }
        let first = said.words.partition_point(|word| word.end <= from);
        let inside = said.words[first..]
            .iter()
            .take_while(|word| word.start < to);
        let mut at = from;
        let mut gap = |start: f64, end: f64, after: usize| {
            if (UNSPOKEN.0..=UNSPOKEN.1).contains(&(end - start)) {
                let before = after.checked_sub(1).map(|index| said.words[index].end);
                let next = said.words.get(after).map(|word| word.start);
                out.push(Filler {
                    kind: Kind::Hesitation,
                    words: after..after,
                    cut: around(sound, before, (start, end), next),
                });
            }
        };
        let mut index = first;
        for word in inside {
            gap(at, word.start, index);
            at = at.max(said.until(index));
            index += 1;
        }
        gap(at, to, index);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound::LEVELS;

    /// Words a third of a second long, a tenth apart, as one stretch of
    /// speech.
    fn said(text: &str) -> (Said, Sound) {
        let mut at = 1.0;
        let words: Vec<Word> = text
            .split(' ')
            .map(|text| {
                let word = Word {
                    start: at,
                    end: at + 0.3,
                    text: text.into(),
                    confidence: 1.0,
                    keyword: false,
                };
                at += 0.4;
                word
            })
            .collect();
        let sound = Sound {
            seconds: at + 1.0,
            levels: vec![-20; ((at + 1.0) * LEVELS as f64) as usize],
            speech: vec![(1.0, at - 0.1)],
        };
        let said = Said {
            heard: vec![(0.0, sound.seconds)],
            words,
            exact: true,
        };
        (said, sound)
    }

    fn found(text: &str) -> Vec<(Kind, String)> {
        let (said, sound) = said(text);
        find(&said, &sound, Some("en"))
            .into_iter()
            .map(|filler| {
                let words: Vec<&str> = said.words[filler.words]
                    .iter()
                    .map(|word| word.text.as_str())
                    .collect();
                (filler.kind, words.join(" "))
            })
            .collect()
    }

    #[test]
    fn ums_repeats_and_habits_are_found() {
        assert_eq!(
            found("So, um, we should go to the the kitchen."),
            vec![
                (Kind::Hesitation, "um,".into()),
                (Kind::Repeat, "the".into())
            ]
        );
        assert_eq!(
            found("and then and then we left"),
            vec![(Kind::Repeat, "and then".into())]
        );
        assert_eq!(
            found("It is, like, the biggest"),
            vec![(Kind::Phrase, "like,".into())]
        );
        // Across a hesitation.
        assert_eq!(
            found("the um the kitchen"),
            vec![
                (Kind::Repeat, "the".into()),
                (Kind::Hesitation, "um".into())
            ]
        );
    }

    #[test]
    fn what_is_meant_is_left() {
        assert_eq!(found("I like it very very much."), vec![]);
        assert_eq!(found("No, no, you know him well"), vec![]);
    }

    #[test]
    fn a_sound_with_no_word_is_a_hesitation() {
        let (mut said, mut sound) = said("we go to the kitchen");
        // "to" was never written: it was an "uh".
        said.words.remove(2);
        let fillers = find(&said, &sound, None);
        assert_eq!(fillers.len(), 1, "{fillers:?}");
        assert_eq!(
            (fillers[0].kind, fillers[0].words.clone()),
            (Kind::Hesitation, 2..2)
        );
        assert!(
            fillers[0].cut.0 >= 1.7 && fillers[0].cut.1 <= 2.2,
            "{fillers:?}"
        );
        // A whole sentence nobody wrote is not.
        sound.speech.push((8.0, 12.0));
        sound.seconds = 13.0;
        said.heard = vec![(0.0, 13.0)];
        assert_eq!(find(&said, &sound, None).len(), 1);
    }
}
