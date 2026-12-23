// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The moments of a long talk that stand on their own: what to make shorts
//! of.
//!
//! Somebody who has not seen the rest has to follow it from its first word,
//! want to know more within a sentence, and be let go where a thought ends.
//! So a moment is whole sentences, and is weighed by
//!
//! - **how it opens**: a question, a figure, the viewer spoken to, a
//!   "never" or a "why"; and not with an "and" or a "he", which need what
//!   came before;
//! - **where it is cut**: a subject is done where the words after have
//!   little to do with the words before, whatever the language;
//! - **how it is said**: louder, livelier and quicker than this speaker's
//!   own rule, with few pauses;
//! - **how it lands**: a full stop and a breath, or better, a laugh or
//!   applause.
//!
//! It is arithmetic over the facts of the files and it is quick, so the
//! list follows the lengths asked for as they are changed. It offers and
//! ranks; a person picks.

use std::collections::{BTreeMap, HashMap, HashSet};

use concat_doc::model::Model;
use concat_doc::{Tick, TickDur};

use crate::edits::{cut_of, seconds};
use crate::fillers::Kind;
use crate::pauses::UNDER;
use crate::sound::LEVELS;
use crate::transcript::{Facts, Line, Placed, Source, What};

/// How long a moment may be, in seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lengths {
    /// The shortest.
    pub least: f64,
    /// The longest.
    pub most: f64,
}

/// A stretch of the timeline that stands on its own.
#[derive(Clone, Debug, PartialEq)]
pub struct Moment {
    /// From here on the timeline...
    pub from: Tick,
    /// ...to here.
    pub to: Tick,
    /// Its first words, to know it by.
    pub title: String,
    /// What it was weighed at: more is better, against the others of the
    /// same timeline and nothing else.
    pub weight: f64,
}

/// A silence this long ends a sentence nobody wrote a full stop to.
const PAUSE: f64 = 1.0;
/// What a sentence ends in.
const FULL_STOPS: [char; 9] = ['.', '!', '?', '…', '。', '？', '！', '؟', '।'];
/// A comma the voice stops this long at is a full stop not written as one,
/// unless what follows it leans on what went before.
const STOP: f64 = 0.4;
/// And so many words do.
const LONGEST: usize = 45;
/// How many words either side of a place are compared to tell whether the
/// subject changes there.
const AROUND: usize = 60;
/// Sound that is no speech is a laugh or applause from this long on.
const LAUGH: f64 = 0.5;
/// The sound left before the first word and after the last.
const LEAD: f64 = 0.12;
const TAIL: f64 = 0.35;
/// The most words of a title.
const TITLE: usize = 9;

/// Words a sentence opens with that lean on the one before it, and words
/// that make a viewer stay, by language.
struct Tongue {
    leaning: &'static [&'static str],
    hooking: &'static [&'static str],
}

/// What is known of each language. One that is not here is weighed by its
/// punctuation, its figures and its sound.
const TONGUES: [(&str, Tongue); 6] = [
    (
        "en",
        Tongue {
            leaning: &[
                "and", "but", "or", "so", "because", "then", "that", "this", "it", "he", "she",
                "they", "them", "his", "her", "their", "which", "also", "these", "those", "it's",
                "that's", "he's", "she's", "they're", "yeah", "yes", "no", "okay", "ok", "well",
            ],
            hooking: &[
                "why", "how", "what", "you", "your", "never", "nobody", "everyone", "secret",
                "mistake", "wrong", "best", "worst", "biggest", "most", "stop", "truth", "imagine",
                "actually", "crazy", "insane", "free", "money", "nothing", "only", "first",
            ],
        },
    ),
    (
        "es",
        Tongue {
            leaning: &[
                "y", "pero", "o", "porque", "entonces", "eso", "esto", "él", "ella", "ellos",
                "también", "que", "sí", "no",
            ],
            hooking: &[
                "por", "cómo", "qué", "tú", "tu", "nunca", "nadie", "todos", "secreto", "error",
                "mejor", "peor", "mayor", "verdad", "imagina", "gratis", "dinero", "nada",
            ],
        },
    ),
    (
        "fr",
        Tongue {
            leaning: &[
                "et", "mais", "ou", "donc", "parce", "alors", "ça", "cela", "il", "elle", "ils",
                "aussi", "qui", "oui", "non",
            ],
            hooking: &[
                "pourquoi", "comment", "quoi", "vous", "tu", "jamais", "personne", "secret",
                "erreur", "meilleur", "pire", "vérité", "imaginez", "gratuit", "argent", "rien",
            ],
        },
    ),
    (
        "de",
        Tongue {
            leaning: &[
                "und", "aber", "oder", "also", "weil", "dann", "das", "dies", "es", "er", "sie",
                "auch", "ja", "nein",
            ],
            hooking: &[
                "warum",
                "wie",
                "was",
                "du",
                "dein",
                "nie",
                "niemand",
                "alle",
                "geheimnis",
                "fehler",
                "beste",
                "schlimmste",
                "größte",
                "wahrheit",
                "stell",
                "kostenlos",
                "geld",
                "nichts",
            ],
        },
    ),
    (
        "pt",
        Tongue {
            leaning: &[
                "e", "mas", "ou", "porque", "então", "isso", "isto", "ele", "ela", "eles",
                "também", "que", "sim", "não",
            ],
            hooking: &[
                "por", "como", "você", "seu", "nunca", "ninguém", "todos", "segredo", "erro",
                "melhor", "pior", "maior", "verdade", "imagine", "grátis", "dinheiro", "nada",
            ],
        },
    ),
    (
        "it",
        Tongue {
            leaning: &[
                "e", "ma", "o", "perché", "quindi", "allora", "questo", "quello", "lui", "lei",
                "loro", "anche", "che", "sì", "no",
            ],
            hooking: &[
                "come", "cosa", "tu", "tuo", "mai", "nessuno", "tutti", "segreto", "errore",
                "migliore", "peggiore", "verità", "immagina", "gratis", "soldi", "niente",
            ],
        },
    ),
];

/// One sentence, and what is known of it.
struct Sentence {
    from: Tick,
    to: Tick,
    /// The first of its words, and the one past its last.
    words: (usize, usize),
    /// How well it opens a moment.
    opens: f64,
    /// Whether it leans on what was said before it.
    leans: bool,
    /// How lively it is said, about zero for this speaker's own rule.
    lively: f64,
    /// Whether it ends as a statement does.
    ended: bool,
    /// Laughter or applause after it.
    laugh: bool,
}

/// The moments of `lines` that stand on their own, the best first, none
/// over another. `language` is the code it is said in; English when nobody
/// says.
pub fn find(
    model: &Model,
    lines: &[Line],
    facts: &Facts,
    lengths: Lengths,
    language: Option<&str>,
) -> Vec<Moment> {
    let mut words: Vec<&Placed> = lines
        .iter()
        .flat_map(|line| &line.words)
        .filter(|word| !word.text.is_empty() && word.filler != Some(Kind::Hesitation))
        .collect();
    words.sort_by_key(|word| word.from);
    let language = language.unwrap_or("en");
    let tongue = TONGUES
        .iter()
        .find(|(code, _)| language.starts_with(code))
        .map(|(_, tongue)| tongue);
    let sentences = sentences(model, &words, facts, tongue);
    let turns = turns(&words, &sentences);

    let mut offers: Vec<(f64, usize, usize)> = Vec::new();
    for (first, opening) in sentences.iter().enumerate() {
        let mut best: Option<(f64, usize)> = None;
        for (last, closing) in sentences.iter().enumerate().skip(first) {
            let long = seconds(closing.to - opening.from);
            if long > lengths.most {
                break;
            }
            if long < lengths.least {
                continue;
            }
            let within = &sentences[first..=last];
            let weight = weigh(within, long, &turns[first..=last + 1]);
            if best.is_none_or(|(most, _)| weight > most) {
                best = Some((weight, last));
            }
        }
        if let Some((weight, last)) = best {
            offers.push((weight, first, last));
        }
    }
    offers.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut taken: Vec<(usize, usize)> = Vec::new();
    let mut out = Vec::new();
    for (weight, first, last) in offers {
        if taken.iter().any(|(from, to)| first <= *to && last >= *from) {
            continue;
        }
        taken.push((first, last));
        let (opening, closing) = (&sentences[first], &sentences[last]);
        let before = opening.words.0.checked_sub(1).map(|index| words[index].to);
        let after = words.get(closing.words.1).map(|word| word.from);
        let (from, to) = aired((opening.from, closing.to), before, after);
        out.push(Moment {
            from,
            to,
            title: title(
                words[opening.words.0..closing.words.1]
                    .iter()
                    .map(|word| &*word.text),
            ),
            weight,
        });
    }
    out
}

/// What a run of sentences is worth, with how far the subject turns before
/// each of them and after the last, 0 to 1.
fn weigh(within: &[Sentence], long: f64, turns: &[f64]) -> f64 {
    let (Some(first), Some(last)) = (within.first(), within.last()) else {
        return f64::MIN;
    };
    let [turn_in, inside @ .., turn_out] = turns else {
        return f64::MIN;
    };
    // Two subjects are two moments.
    let strays = inside.iter().copied().fold(0.0, f64::max);
    let second = within.get(1).map_or(0.0, |sentence| sentence.opens);
    let opens = first.opens + 0.4 * second - if first.leans { 1.0 } else { 0.0 };
    let lands = f64::from(u8::from(last.ended)) * 0.5 + f64::from(u8::from(last.laugh));
    let spoken: f64 = within.iter().map(|s| seconds(s.to - s.from)).sum();
    let lively = within
        .iter()
        .map(|s| s.lively * seconds(s.to - s.from))
        .sum::<f64>()
        / spoken.max(0.1);
    let laughs = within.iter().filter(|s| s.laugh).count().min(3) as f64;
    opens + 0.8 * turn_in + 0.8 * turn_out - 0.8 * strays
        + 0.6 * lands
        + 0.5 * lively
        + 0.2 * laughs
        + 0.6 * (spoken / long.max(0.1) - 1.0)
}

/// The words as sentences, each with what is known of it.
fn sentences(
    model: &Model,
    words: &[&Placed],
    facts: &Facts,
    tongue: Option<&Tongue>,
) -> Vec<Sentence> {
    // The level under which each file is quiet.
    let quiet: BTreeMap<Source, i32> = facts
        .iter()
        .map(|(source, known)| {
            let level = known.sound.speech_level().map_or(0, i32::from);
            (*source, level - UNDER)
        })
        .collect();
    let heard: Vec<Option<Heard>> = words
        .iter()
        .map(|word| hear(model, word, facts, &quiet))
        .collect();
    let rule = middle(heard.iter().flatten().map(|heard| heard.level));
    let mut out = Vec::new();
    let mut begun = 0;
    let mut stopped_before = true;
    for index in 0..words.len() {
        let word = words[index];
        let ended = word
            .text
            .trim_end_matches(['"', '”', '»', ')', '\''])
            .ends_with(FULL_STOPS);
        let gap = words
            .get(index + 1)
            .map_or(f64::INFINITY, |next| seconds(next.from - word.to));
        let comma = word.text.ends_with([',', ';', ':', '、', '，', '،']) && index + 1 - begun > 3;
        let stopped = comma
            && words.get(index + 1).is_none_or(|next| {
                let next = plain(&next.text);
                let next = next.as_str();
                let leans = tongue.is_some_and(|tongue| tongue.leaning.contains(&next));
                let hooks = tongue.is_some_and(|tongue| tongue.hooking.contains(&next));
                // A question run on from a statement begins at its "why".
                let asked = words[index + 1..]
                    .iter()
                    .take(25)
                    .find(|word| word.text.ends_with(FULL_STOPS))
                    .is_some_and(|word| asks(word));
                heard[index].is_some_and(|heard| heard.quiet >= STOP) && !leans || hooks && asked
            });
        if !(ended || stopped || gap >= PAUSE || index + 1 - begun >= LONGEST) {
            continue;
        }
        let said = &words[begun..=index];
        let (from, to) = (said[0].from, word.to);
        let plain: Vec<String> = said.iter().map(|word| plain(&word.text)).collect();
        let levels: Vec<f64> = heard[begun..=index]
            .iter()
            .flatten()
            .map(|heard| heard.level)
            .collect();
        let mean = levels.iter().sum::<f64>() / levels.len().max(1) as f64;
        let spread = (levels
            .iter()
            .map(|level| (level - mean).powi(2))
            .sum::<f64>()
            / levels.len().max(1) as f64)
            .sqrt();
        let louder = if levels.is_empty() { 0.0 } else { mean - rule };
        out.push(Sentence {
            from,
            to,
            words: (begun, index + 1),
            opens: opens(said, &plain, tongue),
            leans: plain
                .first()
                .is_some_and(|word| tongue.is_some_and(|t| t.leaning.contains(&word.as_str())))
                // Cut off at a length, not where the voice stopped.
                || (!stopped_before && said[0].text.starts_with(char::is_lowercase)),
            lively: (louder / 6.0).clamp(-1.0, 1.0) + (spread / 6.0).min(1.0) * 0.5,
            ended: (ended || stopped || gap >= PAUSE) && !asks(word),
            laugh: heard[index].is_some_and(|heard| heard.laugh),
        });
        begun = index + 1;
        stopped_before = ended || stopped || gap >= PAUSE;
    }
    out
}

/// Whether a sentence ending in this word is a question: it opens a moment
/// well, and leaves one in the air that ends on it.
fn asks(word: &Placed) -> bool {
    word.text.ends_with(['?', '？', '؟'])
}

/// How well a sentence opens a moment, 0 to about 2.
fn opens(said: &[&Placed], plain: &[String], tongue: Option<&Tongue>) -> f64 {
    let ends = |mark: &[char]| said.last().is_some_and(|word| word.text.ends_with(mark));
    let asks = said.last().is_some_and(|word| asks(word));
    let calls = ends(&['!', '！']);
    let figure = plain
        .iter()
        .take(14)
        .any(|word| word.chars().any(|c| c.is_ascii_digit()));
    let hooks = tongue.map_or(0, |tongue| {
        plain
            .iter()
            .take(14)
            .filter(|word| tongue.hooking.contains(&word.as_str()))
            .collect::<HashSet<_>>()
            .len()
    });
    // Three words are an answer, not an opening; thirty are a lecture.
    let sized = match said.len() {
        0..=3 => -0.5,
        4..=20 => 0.2,
        _ => 0.0,
    };
    let of = |on: bool, worth: f64| if on { worth } else { 0.0 };
    of(asks, 0.7) + of(calls, 0.2) + of(figure, 0.35) + 0.25 * hooks.min(3) as f64 + sized
}

/// How a word sounds.
#[derive(Clone, Copy)]
struct Heard {
    level: f64,
    /// The seconds of quiet before the next word. The word may be timed to
    /// the next one's beginning, over them.
    quiet: f64,
    /// Something loud that is no speech follows it.
    laugh: bool,
}

/// How a word sounds in the file its clip plays.
fn hear(
    model: &Model,
    word: &Placed,
    facts: &Facts,
    quiet: &BTreeMap<Source, i32>,
) -> Option<Heard> {
    let What::Word(index) = word.spot.what else {
        return None;
    };
    let cut = cut_of(model.items.get(word.spot.clip)?)?;
    let known = facts.get(&(cut.media, cut.stream))?;
    let said = known.said.as_ref()?.words.get(index)?;
    let levels = known.sound.levels_in(said.start, said.end);
    let level = levels.iter().map(|level| f64::from(*level)).sum::<f64>() / levels.len() as f64;
    // After the word, until somebody speaks again.
    let speech = &known.sound.speech;
    let next = speech.get(speech.partition_point(|s| s.0 <= said.end));
    let until = next
        .map_or(known.sound.seconds, |s| s.0)
        .min(said.end + 2.5);
    let voice = speech.get(speech.partition_point(|s| s.1 < said.end - 0.05));
    let ended = voice.map_or(said.end, |s| if s.0 <= said.end { s.1 } else { said.end });
    let loud = *quiet.get(&(cut.media, cut.stream))?;
    let noise = known
        .sound
        .levels_in(ended + 0.05, until)
        .iter()
        .filter(|level| i32::from(**level) > loud)
        .count();
    let next = known.said.as_ref()?.words.get(index + 1);
    let next = next.map_or(known.sound.seconds, |next| next.start);
    let quiet = known
        .sound
        .levels_in(said.start, next + 0.1)
        .split(|level| i32::from(*level) > loud)
        .map(<[i8]>::len)
        .max()
        .unwrap_or(0);
    Some(Heard {
        quiet: quiet as f64 / LEVELS as f64,
        level: if levels.is_empty() {
            f64::from(loud)
        } else {
            level
        },
        laugh: noise as f64 / LEVELS as f64 >= LAUGH,
    })
}

/// How far the subject turns before each sentence and after the last: 0 for
/// the same words either side, 1 for the most that it turns in this talk.
fn turns(words: &[&Placed], sentences: &[Sentence]) -> Vec<f64> {
    let plain: Vec<String> = words.iter().map(|word| stem(&word.text)).collect();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for word in &plain {
        *counts.entry(word).or_default() += 1;
    }
    // A word said all the time is about nothing, and one said once ties
    // nothing to anything.
    let common = (words.len() / 60).max(6);
    let about = |word: &str| word.chars().count() > 2 && (2..=common).contains(&counts[word]);
    let bag = |range: std::ops::Range<usize>| {
        let mut bag: BTreeMap<&str, f64> = BTreeMap::new();
        for word in &plain[range] {
            if about(word) {
                *bag.entry(word).or_default() += 1.0;
            }
        }
        bag
    };
    let mut out: Vec<f64> = sentences
        .iter()
        .map(|sentence| sentence.words.0)
        .chain([words.len()])
        .map(|at| {
            // Nothing to compare: where a talk begins is a greeting as
            // often as not, and no better a place than another.
            if at == 0 || at >= words.len() {
                return 0.5;
            }
            let before = bag(at.saturating_sub(AROUND)..at);
            let after = bag(at..(at + AROUND).min(words.len()));
            let dot: f64 = before
                .iter()
                .filter_map(|(word, count)| Some(count * after.get(word)?))
                .sum();
            let long = |bag: &BTreeMap<&str, f64>| bag.values().map(|c| c * c).sum::<f64>().sqrt();
            let long = long(&before) * long(&after);
            // Too little either side to tell: no turn known of.
            if long == 0.0 { 0.0 } else { 1.0 - dot / long }
        })
        .collect();
    let inner = out.len().saturating_sub(1);
    if inner > 1 {
        let (least, most) = out[1..inner]
            .iter()
            .fold((f64::MAX, f64::MIN), |(l, m), t| (l.min(*t), m.max(*t)));
        for turn in &mut out[1..inner] {
            *turn = (*turn - least) / (most - least).max(1e-9);
        }
    }
    out
}

/// A stretch of talking with a breath of the quiet either side of it, and
/// never more than half of that quiet: what is said `before` it, and
/// `after`, may be used too.
pub fn aired((from, to): (Tick, Tick), before: Option<Tick>, after: Option<Tick>) -> (Tick, Tick) {
    let some = |most: f64, quiet: Option<TickDur>| {
        let quiet = quiet.map_or(most, |quiet| (seconds(quiet) / 2.0).clamp(0.0, most));
        TickDur::from_millis((quiet * 1000.0) as i64).unwrap_or(TickDur::ZERO)
    };
    (
        (from - some(LEAD, before.map(|before| from - before))).max(Tick::ZERO),
        to + some(TAIL, after.map(|after| after - to)),
    )
}

/// The first of some words, as a name for what they say.
pub fn title<'a>(words: impl Iterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for (index, word) in words.filter(|word| !word.is_empty()).enumerate() {
        if index == TITLE {
            out.push('…');
            break;
        }
        if index > 0 && concat_doc::model::spaced(&out, word) {
            out.push(' ');
        }
        out.push_str(word);
        if word.ends_with(['.', '!', '?', '。', '？', '！']) && index >= 3 {
            break;
        }
    }
    capital(out.trim_end_matches(['.', ',', ';', ':', '。']))
}

/// Words as they begin a sentence.
pub fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

/// A word as it is compared: lower case, no punctuation round it.
fn plain(word: &str) -> String {
    word.trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
}

/// What a word is about, near enough in any language that has endings: how
/// it begins. "Rent", "rented" and "rental" are one.
fn stem(word: &str) -> String {
    let word = plain(word);
    let keep = if word.chars().count() >= 8 { 5 } else { 4 };
    word.chars().take(keep).collect()
}

/// The middle of some numbers; zero for none.
fn middle(numbers: impl Iterator<Item = f64>) -> f64 {
    let mut all: Vec<f64> = numbers.collect();
    all.sort_by(f64::total_cmp);
    all.get(all.len() / 2).copied().unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound::Sound;
    use crate::transcript::{Known, lines};
    use crate::words::{Said, Word};
    use concat_doc::commands::{Command, made};
    use concat_doc::model::{ItemId, Media, MediaId, MediaKind, SequenceId, Size};
    use concat_doc::{Document, TICKS_PER_SECOND, TickLen, TypedId};
    use std::sync::Arc;

    fn run<I: TypedId>(doc: &mut Document<Model>, command: Command) -> I {
        let (after, applied) = made(doc, &command).unwrap();
        *doc = after;
        applied.created.unwrap().typed().unwrap()
    }

    /// A talk of three words a second, half a second after each sentence,
    /// and the seconds each sentence starts at.
    fn talk(text: &str) -> (Document<Model>, SequenceId, Facts, Vec<f64>) {
        let mut at = 1.0;
        let mut words = Vec::new();
        let mut starts = vec![at];
        for text in text.split_whitespace() {
            words.push(Word {
                start: at,
                end: at + 0.3,
                text: text.into(),
                confidence: 1.0,
                keyword: false,
            });
            at += 1.0 / 3.0;
            if text.ends_with(['.', '?', '!']) {
                at += 0.5;
                starts.push(at);
            }
        }
        let whole = at.ceil() + 2.0;
        let mut levels = vec![-60; whole as usize * LEVELS];
        for word in &words {
            let at = |s: f64| (s * LEVELS as f64) as usize;
            levels[at(word.start)..at(word.end)].fill(-20);
        }
        let sound = Sound {
            seconds: whole,
            levels,
            speech: words.iter().map(|word| (word.start, word.end)).collect(),
        };
        let said = Said {
            heard: vec![(0.0, whole)],
            words,
            exact: true,
        };
        let mut doc = Document::new();
        let sequence = run(&mut doc, Command::AddTimeline);
        let media: MediaId = run(
            &mut doc,
            Command::AddMedia {
                media: Media {
                    path: "talk.mp4".into(),
                    name: "talk.mp4".into(),
                    kind: MediaKind::Video,
                    length: TickLen::new(whole as i64 * TICKS_PER_SECOND),
                    size: Size::new(1920, 1080),
                    has_sound: true,
                    ..Media::default()
                },
            },
        );
        let _: ItemId = run(
            &mut doc,
            Command::AddClipAtFirstFree {
                media,
                start: Tick::ZERO,
            },
        );
        let known = Known {
            sound: Arc::new(sound),
            said: Some(Arc::new(said)),
            fillers: Arc::from([]),
        };
        (doc, sequence, [((media, None), known)].into(), starts)
    }

    const TALK: &str = "The garden was planted in spring with beans and roses. \
        And the roses in the garden needed water every morning. \
        So the beans grew over the garden wall by summer. \
        Why does nobody tell you the biggest mistake with money? \
        Banks lend money that savers never agreed to lend. \
        Every bank keeps only a little money for savers. \
        Savers trust the bank and the bank trusts nobody. \
        Our bicycle trip began on a wet road near the river. \
        Then the bicycle lost a wheel beside the river road. \
        They carried the bicycle along the road until dark.";

    fn moments(text: &str, least: f64, most: f64) -> (Vec<Moment>, Vec<f64>) {
        let (doc, sequence, facts, starts) = talk(text);
        let lines = lines(doc.tables(), sequence, &facts);
        let lengths = Lengths { least, most };
        (
            find(doc.tables(), &lines, &facts, lengths, Some("en")),
            starts,
        )
    }

    #[test]
    fn the_best_moment_opens_on_the_question_and_ends_with_its_subject() {
        let (found, starts) = moments(TALK, 10.0, 18.0);
        let best = &found[0];
        assert!(best.title.starts_with("Why does nobody"), "{found:#?}");
        assert!((seconds(best.from - Tick::ZERO) - (starts[3] - LEAD)).abs() < 0.01);
        let end = seconds(best.to - Tick::ZERO);
        assert!(
            end > starts[6] && end < starts[7] + 0.01,
            "{end} in {starts:?}"
        );
    }

    #[test]
    fn moments_hold_to_the_lengths_and_keep_off_one_another() {
        let (mut found, _) = moments(TALK, 6.0, 12.0);
        assert!(found.len() >= 2);
        found.sort_by_key(|moment| moment.from);
        for moment in &found {
            let long = seconds(moment.to - moment.from);
            assert!((6.0..=12.0 + LEAD + TAIL).contains(&long), "{long}");
        }
        assert!(found.windows(2).all(|two| two[0].to <= two[1].from));
    }

    #[test]
    #[ignore = "a measurement, not a check"]
    fn an_hour_of_talking() {
        let (doc, sequence, facts, _) = talk(&TALK.repeat(120));
        let lines = lines(doc.tables(), sequence, &facts);
        let lengths = Lengths {
            least: 30.0,
            most: 60.0,
        };
        let begun = std::time::Instant::now();
        let found = find(doc.tables(), &lines, &facts, lengths, Some("en"));
        println!(
            "{} of {:.0} s in {:.1?}",
            found.len(),
            seconds(lines.last().unwrap().start() - Tick::ZERO),
            begun.elapsed()
        );
    }

    #[test]
    fn little_said_offers_nothing() {
        assert!(moments("Hello there.", 10.0, 30.0).0.is_empty());
        assert!(moments("", 10.0, 30.0).0.is_empty());
    }

    #[test]
    fn a_question_run_on_from_a_statement_opens_at_its_why() {
        let (found, starts) = moments(
            "The bench is bolted to the cold stone floor, why do most people ruin \
             their first loaf? Nobody ever waits long enough for the dough to rise. \
             Dough that has not doubled turns into a brick every time.",
            8.0,
            14.0,
        );
        assert!(found[0].title.starts_with("Why do most"), "{found:#?}");
        assert!(seconds(found[0].to - Tick::ZERO) > starts[2], "{found:#?}");
    }
}
