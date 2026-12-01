// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! English in the model's phonemes, American or British, with no speech
//! engine underneath.
//!
//! 1. **Numbers in words** ([`normalize`]): money (`$12.50` is twelve
//!    dollars and fifty cents), percentages, ordinals (`21st`), clock times
//!    (`10:05` is ten oh five), years (`1984` is nineteen eighty-four), ISO
//!    dates, decimals, and plain numbers to the trillions.
//! 2. **Words in the dictionaries** ([`Lexicon`]): two pronouncing
//!    dictionaries per side, about 180,000 words between them, the
//!    hand-checked one first. A word they lack is tried as a plural, a
//!    possessive, a past tense or an `-ing` form of one they have, an
//!    acronym is spelt out letter by letter, and a word that is two words
//!    run together is read as both.
//! 3. **The rest by rule** ([`spell`]): letters to sounds by spelling
//!    pattern, stress on the first syllable unless a suffix moves it, and
//!    unstressed vowels reduced. Right for regular spellings; a name from
//!    another language, or a word like `colonel`, comes out as it is
//!    spelt.
//!
//! Short function words take their weak forms as the next word asks:
//! `the` before a vowel is `ði`, `to` is `tə` before a consonant.

use std::collections::HashMap;
use std::path::Path;

/// One dictionary entry: a word's phonemes, or, for a word read two ways
/// (`read`, `live`), its reading by part of speech. Without a tagger the
/// default reading is taken, and the one for a word at the end of a
/// phrase where the entry has one.
#[derive(Clone, Debug)]
enum Entry {
    Plain(Box<str>),
    Tagged {
        default: Option<Box<str>>,
        /// At the end of a phrase: `by` stressed.
        last: Option<Box<str>>,
    },
}

/// The US or British pronouncing dictionaries, as one lookup.
pub struct Lexicon {
    british: bool,
    gold: HashMap<String, Entry>,
    silver: HashMap<String, Entry>,
}

fn read_entries(path: &Path) -> Result<HashMap<String, Entry>, String> {
    let bytes = std::fs::read(path)
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
    let raw: HashMap<String, serde_json::Value> = serde_json::from_slice(&bytes)
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
    let text = |value: Option<&serde_json::Value>| {
        value
            .and_then(serde_json::Value::as_str)
            .map(|text| text.into())
    };
    Ok(raw
        .into_iter()
        .filter_map(|(word, value)| {
            let entry = match &value {
                serde_json::Value::String(phonemes) => Entry::Plain(phonemes.as_str().into()),
                serde_json::Value::Object(tags) => Entry::Tagged {
                    default: text(tags.get("DEFAULT")),
                    last: text(tags.get("None")),
                },
                _ => return None,
            };
            Some((word, entry))
        })
        .collect())
}

const PRIMARY: char = 'ˈ';
const SECONDARY: char = 'ˌ';

/// Vowels, diphthongs written as one symbol among them.
fn is_vowel(c: char) -> bool {
    "AIOQWYaiuæɑɒɔəɛɜɪʊʌᵻ".contains(c)
}

fn is_consonant(c: char) -> bool {
    "bdfhjklmnpstvwzðŋɡɹɾʃʒʤʧθ".contains(c)
}

/// Punctuation the model reads as a pause, quotes apart.
fn is_pause(c: char) -> bool {
    ";:,.!?—…".contains(c)
}

/// Stress laid on `ps` as a word's capitals or its place ask: below -1
/// none at all; -1 (or 0 where there is a primary) primary demoted to
/// secondary; 0 to 1 a secondary where there is none; 1 and up a primary
/// where there is only a secondary, past 1 a primary where there is none.
fn apply_stress(ps: &str, stress: Option<f32>) -> String {
    let Some(stress) = stress else {
        return ps.to_owned();
    };
    let has = |c: char| ps.contains(c);
    let no_marks = !has(PRIMARY) && !has(SECONDARY);
    let no_vowels = !ps.chars().any(is_vowel);
    if stress < -1.0 {
        ps.replace([PRIMARY, SECONDARY], "")
    } else if stress == -1.0 || ((stress == 0.0 || stress == -0.5) && has(PRIMARY)) {
        ps.replace(SECONDARY, "")
            .replace(PRIMARY, &SECONDARY.to_string())
    } else if (stress == 0.0 || stress == 0.5 || stress == 1.0) && no_marks {
        if no_vowels {
            ps.to_owned()
        } else {
            restress(&format!("{SECONDARY}{ps}"))
        }
    } else if stress >= 1.0 && !has(PRIMARY) && has(SECONDARY) {
        ps.replace(SECONDARY, &PRIMARY.to_string())
    } else if stress > 1.0 && no_marks {
        if no_vowels {
            ps.to_owned()
        } else {
            restress(&format!("{PRIMARY}{ps}"))
        }
    } else {
        ps.to_owned()
    }
}

/// Each stress mark moved to just before the vowel it stresses.
fn restress(ps: &str) -> String {
    let chars: Vec<char> = ps.chars().collect();
    let mut placed: Vec<(f32, char)> = chars
        .iter()
        .enumerate()
        .map(|(index, c)| (index as f32, *c))
        .collect();
    for (index, c) in chars.iter().enumerate() {
        if *c == PRIMARY || *c == SECONDARY {
            if let Some(vowel) = (index..chars.len()).find(|&at| is_vowel(chars[at])) {
                placed[index].0 = vowel as f32 - 0.5;
            }
        }
    }
    placed.sort_by(|a, b| a.0.total_cmp(&b.0));
    placed.into_iter().map(|(_, c)| c).collect()
}

fn is_upper(word: &str) -> bool {
    word.chars().any(char::is_alphabetic) && word.to_uppercase() == word
}

fn is_lower(word: &str) -> bool {
    word.to_lowercase() == word
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase(),
        None => String::new(),
    }
}

/// `word` in `table` as asked, or capitalised or lowercased: the
/// dictionaries hold a word of two letters and more in one case or the
/// other.
fn find<'a>(table: &'a HashMap<String, Entry>, word: &str) -> Option<&'a Entry> {
    if let Some(entry) = table.get(word) {
        return Some(entry);
    }
    if word.chars().count() < 2 {
        return None;
    }
    if is_lower(word) {
        let capital = capitalize(word);
        if capital != word {
            return table.get(&capital);
        }
    } else if word == capitalize(word) {
        return table.get(&word.to_lowercase());
    }
    None
}

impl Lexicon {
    /// Reads `<side>_gold.json` and `<side>_silver.json` from `dir`.
    pub fn load(dir: &Path, side: &str, british: bool) -> Result<Lexicon, String> {
        let started = std::time::Instant::now();
        let gold = read_entries(&dir.join(format!("{side}_gold.json")))?;
        let silver = read_entries(&dir.join(format!("{side}_silver.json")))?;
        log::info!(
            "tts: {} English words read in {:.0} ms",
            gold.len() + silver.len(),
            started.elapsed().as_secs_f64() * 1000.0
        );
        Ok(Lexicon {
            british,
            gold,
            silver,
        })
    }

    /// A dictionary of the given words alone, for tests.
    #[cfg(test)]
    pub(crate) fn of(british: bool, words: &[(&str, &str)]) -> Lexicon {
        Lexicon {
            british,
            gold: words
                .iter()
                .map(|(word, ps)| ((*word).to_owned(), Entry::Plain((*ps).into())))
                .collect(),
            silver: HashMap::new(),
        }
    }

    /// A word's entry in either dictionary, in the case it is asked in, or
    /// capitalised or lowercased as the dictionaries hold words of two
    /// letters and more.
    fn entry(&self, word: &str, gold_only: bool) -> Option<(&Entry, bool)> {
        if let Some(entry) = find(&self.gold, word) {
            return Some((entry, true));
        }
        if gold_only {
            return None;
        }
        find(&self.silver, word).map(|entry| (entry, false))
    }

    fn contains(&self, word: &str) -> bool {
        self.entry(word, false).is_some()
    }

    fn gold(&self, word: &str) -> Option<String> {
        match self.entry(word, true)?.0 {
            Entry::Plain(ps) => Some(ps.to_string()),
            Entry::Tagged { default, .. } => default.as_ref().map(ToString::to_string),
        }
    }

    /// Whether a word can be read from the dictionaries as it stands.
    fn is_known(&self, word: &str) -> bool {
        if self.contains(word) || symbol_word(word).is_some() {
            return true;
        }
        if !word.chars().all(|c| c.is_ascii_alphabetic() || c == '\'') {
            return false;
        }
        if word.chars().count() == 1 {
            return true;
        }
        if is_upper(word) && self.gold.contains_key(&word.to_lowercase()) {
            return true;
        }
        let tail: String = word.chars().skip(1).collect();
        tail.to_uppercase() == tail
    }

    /// An acronym, letter by letter, the last letter stressed.
    fn letters(&self, word: &str) -> Option<String> {
        let mut ps = String::new();
        for c in word.chars().filter(|c| c.is_alphabetic()) {
            ps.push_str(&self.gold(&c.to_uppercase().to_string())?);
        }
        let ps = apply_stress(&ps, Some(0.0));
        Some(match ps.rfind(SECONDARY) {
            Some(at) => format!("{}{PRIMARY}{}", &ps[..at], &ps[at + SECONDARY.len_utf8()..]),
            None => ps,
        })
    }

    /// A known word's phonemes. `last` is the word ending its phrase.
    fn lookup(&self, word: &str, stress: Option<f32>, last: bool) -> Option<String> {
        let mut word = word.to_owned();
        if is_upper(&word) && !self.gold.contains_key(&word) {
            word = word.to_lowercase();
        }
        let ps = match self.entry(&word, false).map(|(entry, _)| entry) {
            Some(Entry::Plain(ps)) => Some(ps.to_string()),
            Some(Entry::Tagged { default, last: end }) => if last && end.is_some() {
                end.clone()
            } else {
                default.clone()
            }
            .map(|ps| ps.to_string()),
            None => None,
        };
        match ps {
            Some(ps) => Some(apply_stress(&ps, stress)),
            None => self.letters(&word),
        }
    }

    fn plural(&self, stem: &str) -> String {
        match stem.chars().last() {
            Some(c) if "ptkfθ".contains(c) => format!("{stem}s"),
            Some(c) if "szʃʒʧʤ".contains(c) => {
                format!("{stem}{}z", if self.british { 'ɪ' } else { 'ᵻ' })
            }
            _ => format!("{stem}z"),
        }
    }

    fn stem_s(&self, word: &str, stress: Option<f32>) -> Option<String> {
        let n = word.len();
        if n < 3 || !word.ends_with('s') {
            return None;
        }
        let stem = if !word.ends_with("ss") && self.is_known(&word[..n - 1]) {
            word[..n - 1].to_owned()
        } else if (word.ends_with("'s")
            || (n > 4 && word.ends_with("es") && !word.ends_with("ies")))
            && self.is_known(&word[..n - 2])
        {
            word[..n - 2].to_owned()
        } else if n > 4 && word.ends_with("ies") && self.is_known(&format!("{}y", &word[..n - 3])) {
            format!("{}y", &word[..n - 3])
        } else {
            return None;
        };
        Some(self.plural(&self.lookup(&stem, stress, false)?))
    }

    fn past(&self, stem: &str) -> String {
        let chars: Vec<char> = stem.chars().collect();
        let weak = if self.british { 'ɪ' } else { 'ᵻ' };
        match chars.last() {
            Some(c) if "pkfθʃsʧ".contains(*c) => format!("{stem}t"),
            Some('d') => format!("{stem}{weak}d"),
            Some('t') if self.british || chars.len() < 2 => format!("{stem}ɪd"),
            Some('t') if "AIOWYiuæɑəɛɪɹʊʌ".contains(chars[chars.len() - 2]) => {
                let head: String = chars[..chars.len() - 1].iter().collect();
                format!("{head}ɾᵻd")
            }
            Some('t') => format!("{stem}ᵻd"),
            _ => format!("{stem}d"),
        }
    }

    fn stem_ed(&self, word: &str, stress: Option<f32>) -> Option<String> {
        let n = word.len();
        if n < 4 || !word.ends_with('d') {
            return None;
        }
        let stem = if !word.ends_with("dd") && self.is_known(&word[..n - 1]) {
            &word[..n - 1]
        } else if n > 4
            && word.ends_with("ed")
            && !word.ends_with("eed")
            && self.is_known(&word[..n - 2])
        {
            &word[..n - 2]
        } else {
            return None;
        };
        Some(self.past(&self.lookup(stem, stress, false)?))
    }

    fn ing(&self, stem: &str) -> Option<String> {
        let chars: Vec<char> = stem.chars().collect();
        if self.british {
            if chars.last().is_some_and(|c| "əː".contains(*c)) {
                return None;
            }
        } else if chars.len() > 1
            && chars[chars.len() - 1] == 't'
            && "AIOWYiuæɑəɛɪɹʊʌ".contains(chars[chars.len() - 2])
        {
            let head: String = chars[..chars.len() - 1].iter().collect();
            return Some(format!("{head}ɾɪŋ"));
        }
        Some(format!("{stem}ɪŋ"))
    }

    fn stem_ing(&self, word: &str, stress: Option<f32>) -> Option<String> {
        let n = word.len();
        if n < 5 || !word.ends_with("ing") {
            return None;
        }
        let bytes = word.as_bytes();
        let doubled =
            n > 5 && bytes[n - 4] == bytes[n - 5] && b"bcdgklmnprstvxz".contains(&bytes[n - 4]);
        let stem = if n > 5 && self.is_known(&word[..n - 3]) {
            word[..n - 3].to_owned()
        } else if self.is_known(&format!("{}e", &word[..n - 3])) {
            format!("{}e", &word[..n - 3])
        } else if (doubled || word.ends_with("cking")) && self.is_known(&word[..n - 4]) {
            word[..n - 4].to_owned()
        } else {
            return None;
        };
        self.ing(&self.lookup(&stem, stress, false)?)
    }

    /// A word's phonemes from the dictionaries, as they are or through a
    /// suffix; `None` when they cannot say.
    fn known_word(&self, word: &str, stress: Option<f32>, last: bool) -> Option<String> {
        let mut word = word.to_owned();
        let lower = word.to_lowercase();
        if word.chars().count() > 1
            && word.replace('\'', "").chars().all(char::is_alphabetic)
            && word != lower
            && !self.contains(&word)
            && (is_upper(&word) || word == capitalize(&word))
            && (self.contains(&lower)
                || self.stem_s(&lower, stress).is_some()
                || self.stem_ed(&lower, stress).is_some()
                || self.stem_ing(&lower, stress).is_some())
        {
            word = lower;
        }
        if self.is_known(&word) {
            return self.lookup(&word, stress, last);
        }
        if let Some(stem) = word.strip_suffix("s'")
            && self.is_known(&format!("{stem}'s"))
        {
            return self.lookup(&format!("{stem}'s"), stress, last);
        }
        if let Some(stem) = word.strip_suffix('\'')
            && self.is_known(stem)
        {
            return self.lookup(stem, stress, last);
        }
        self.stem_s(&word, stress)
            .or_else(|| self.stem_ed(&word, stress))
            .or_else(|| self.stem_ing(&word, Some(stress.unwrap_or(0.5))))
    }

    /// A word the dictionaries lack, read as two they have run together:
    /// the split whose parts are longest, each at least three letters.
    fn compound(&self, word: &str) -> Option<String> {
        let lower = word.to_lowercase();
        let n = lower.len();
        if n < 6 || !lower.is_ascii() {
            return None;
        }
        let best = (3..=n - 3)
            .filter(|&at| self.contains(&lower[..at]) && self.contains(&lower[at..]))
            .max_by_key(|&at| at.min(n - at))?;
        let head = self.lookup(&lower[..best], None, false)?;
        let tail = self.lookup(&lower[best..], Some(-1.0), false)?;
        Some(format!("{head}{tail}"))
    }

    /// One word: its weak form where it has one, the dictionaries, then
    /// two words run together, then the spelling rules. `next_vowel` is
    /// whether the next word starts with a vowel, `None` at a pause.
    pub fn word(&self, word: &str, next_vowel: Option<bool>) -> String {
        if let Some(ps) = self.special(word, next_vowel) {
            return ps;
        }
        let stress = if is_lower(word) {
            None
        } else if is_upper(word) {
            Some(2.0)
        } else {
            Some(0.5)
        };
        if let Some(ps) = self.known_word(word, stress, next_vowel.is_none()) {
            return ps;
        }
        if let Some(ps) = self.compound(word) {
            return ps;
        }
        spell(word, self.british)
    }

    /// The function words whose reading turns on the next word, and the
    /// symbols said as words.
    fn special(&self, word: &str, next_vowel: Option<bool>) -> Option<String> {
        if let Some(said) = symbol_word(word) {
            return self.lookup(said, None, false);
        }
        let trimmed = word.trim_matches('.');
        if trimmed.contains('.')
            && trimmed.replace('.', "").chars().all(char::is_alphabetic)
            && trimmed.split('.').all(|part| part.chars().count() < 3)
        {
            return self.letters(word);
        }
        Some(match word {
            "a" | "A" => "ɐ".to_owned(),
            "am" | "Am" | "AM" => {
                if next_vowel.is_none() || word != "am" {
                    self.gold("am")?
                } else {
                    "ɐm".to_owned()
                }
            }
            "an" | "An" | "AN" => "ɐn".to_owned(),
            "I" => format!("{SECONDARY}I"),
            "to" | "To" | "TO" => match next_vowel {
                None => self.gold("to")?,
                Some(false) => "tə".to_owned(),
                Some(true) => "tʊ".to_owned(),
            },
            "in" | "In" | "IN" => {
                if next_vowel.is_none() {
                    format!("{PRIMARY}ɪn")
                } else {
                    "ɪn".to_owned()
                }
            }
            "the" | "The" | "THE" => {
                if next_vowel == Some(true) {
                    "ði".to_owned()
                } else {
                    "ðə".to_owned()
                }
            }
            "vs" | "vs." | "Vs." => self.lookup("versus", None, false)?,
            _ => return None,
        })
    }

    /// Text in phonemes: numbers in words, then each word read with what
    /// follows it in mind, the punctuation kept as the pauses the model
    /// reads.
    pub fn phonemize(&self, text: &str) -> String {
        let text = normalize(text);
        let tokens = tokenize(&text);
        let mut out: Vec<String> = vec![String::new(); tokens.len()];
        let mut next_vowel: Option<bool> = None;
        for (index, token) in tokens.iter().enumerate().rev() {
            match token {
                Token::Word(word) => {
                    let ps = self.compound_word(word, next_vowel);
                    if let Some(first) = ps
                        .chars()
                        .find(|c| is_vowel(*c) || is_consonant(*c) || is_pause(*c))
                    {
                        next_vowel = if is_pause(first) {
                            None
                        } else {
                            Some(is_vowel(first))
                        };
                    }
                    out[index] = ps;
                }
                Token::Mark(mark) => {
                    if is_pause(*mark) {
                        next_vowel = None;
                    }
                    out[index] = mark.to_string();
                }
                Token::Space => out[index] = " ".to_owned(),
            }
        }
        let joined: String = out.concat();
        let mut result = String::with_capacity(joined.len());
        // One space between words, none before a mark that closes.
        for c in joined.chars() {
            if c == ' ' && result.ends_with(' ') {
                continue;
            }
            if ",.!?;:)”…".contains(c) && result.ends_with(' ') {
                result.pop();
            }
            result.push(c);
        }
        // The model was trained with flaps and glottal stops written as
        // their nearest stops.
        result.trim().replace('ɾ', "T").replace('ʔ', "t")
    }

    /// A word that may be hyphenated: the whole if the dictionaries know
    /// it, else each part, the lighter of two stressed parts demoted.
    fn compound_word(&self, word: &str, next_vowel: Option<bool>) -> String {
        if !word.contains('-') || self.contains(word) {
            return self.word(word, next_vowel);
        }
        let parts: Vec<&str> = word.split('-').filter(|part| !part.is_empty()).collect();
        let mut said: Vec<String> = parts
            .iter()
            .enumerate()
            .map(|(index, part)| {
                self.word(
                    part,
                    if index + 1 == parts.len() {
                        next_vowel
                    } else {
                        None
                    },
                )
            })
            .collect();
        let stressed = said.iter().filter(|ps| ps.contains(PRIMARY)).count();
        if said.len() >= 2
            && stressed > said.len().div_ceil(2).max(1) - usize::from(said.len() % 2 == 0)
        {
            let mut order: Vec<usize> = (0..said.len()).collect();
            order.sort_by_key(|&index| {
                (
                    said[index].contains(PRIMARY),
                    said[index]
                        .chars()
                        .map(|c| if "AIOQWYʤʧ".contains(c) { 2 } else { 1 })
                        .sum::<usize>(),
                )
            });
            for &index in order.iter().take(said.len() / 2) {
                said[index] = apply_stress(&said[index], Some(-0.5));
            }
        }
        said.concat()
    }
}

/// Symbols said as words.
fn symbol_word(word: &str) -> Option<&'static str> {
    Some(match word {
        "%" => "percent",
        "&" => "and",
        "+" => "plus",
        "@" => "at",
        _ => return None,
    })
}

// ── Tokens ───────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Word(String),
    /// A punctuation mark the model reads.
    Mark(char),
    Space,
}

/// Words (letters, with apostrophes and hyphens inside), the marks the
/// model reads, and the spaces between. Anything else is a space.
fn tokenize(text: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut word = String::new();
    let chars: Vec<char> = text.chars().collect();
    let flush = |word: &mut String, tokens: &mut Vec<Token>| {
        let trimmed = word.trim_matches(|c| c == '\'' || c == '-');
        if !trimmed.is_empty() {
            tokens.push(Token::Word(trimmed.to_owned()));
        }
        word.clear();
    };
    for (index, &c) in chars.iter().enumerate() {
        let inside = |c: char| c.is_alphanumeric();
        let before = index > 0 && inside(chars[index - 1]);
        let after = chars.get(index + 1).is_some_and(|next| inside(*next));
        if c.is_alphabetic() || symbol_word(&c.to_string()).is_some() && word.is_empty() {
            if symbol_word(&c.to_string()).is_some() {
                flush(&mut word, &mut tokens);
                tokens.push(Token::Word(c.to_string()));
                continue;
            }
            word.push(c);
        } else if (c == '\'' || c == '-') && before && after {
            word.push(c);
        } else if c == '.' && before && after && !word.is_empty() {
            // `U.S.`, `e.g.`: an initialism keeps its dots.
            word.push(c);
        } else {
            if c == '.' && !word.is_empty() && word.contains('.') {
                word.push(c);
                flush(&mut word, &mut tokens);
                continue;
            }
            flush(&mut word, &mut tokens);
            match c {
                ';' | ':' | ',' | '.' | '!' | '?' | '—' | '…' | '"' | '(' | ')' | '“' | '”' => {
                    tokens.push(Token::Mark(c))
                }
                '–' => tokens.push(Token::Mark('—')),
                '-' if !before && !after => tokens.push(Token::Mark('—')),
                '«' => tokens.push(Token::Mark('“')),
                '»' => tokens.push(Token::Mark('”')),
                '[' | '{' => tokens.push(Token::Mark('(')),
                ']' | '}' => tokens.push(Token::Mark(')')),
                _ => tokens.push(Token::Space),
            }
        }
    }
    flush(&mut word, &mut tokens);
    tokens
}

// ── Numbers ──────────────────────────────────────────────────────────────

const ONES: [&str; 20] = [
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
];
const TENS: [&str; 10] = [
    "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
];
const SCALES: [&str; 5] = ["", "thousand", "million", "billion", "trillion"];

/// A whole number in words, without "and": 101 is one hundred one.
pub fn cardinal(n: u64) -> String {
    if n < 20 {
        return ONES[n as usize].to_owned();
    }
    if n < 100 {
        let (tens, ones) = (n / 10, n % 10);
        return if ones == 0 {
            TENS[tens as usize].to_owned()
        } else {
            format!("{}-{}", TENS[tens as usize], ONES[ones as usize])
        };
    }
    if n < 1000 {
        let rest = n % 100;
        let head = format!("{} hundred", ONES[(n / 100) as usize]);
        return if rest == 0 {
            head
        } else {
            format!("{head} {}", cardinal(rest))
        };
    }
    let mut groups = Vec::new();
    let mut rest = n;
    while rest > 0 {
        groups.push(rest % 1000);
        rest /= 1000;
    }
    if groups.len() > SCALES.len() {
        // Past the trillions, digit by digit.
        return n
            .to_string()
            .chars()
            .map(|d| ONES[d.to_digit(10).unwrap_or(0) as usize])
            .collect::<Vec<_>>()
            .join(" ");
    }
    groups
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, group)| **group > 0)
        .map(|(scale, group)| {
            if scale == 0 {
                cardinal(*group)
            } else {
                format!("{} {}", cardinal(*group), SCALES[scale])
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A number's place in words: 21 is twenty-first.
pub fn ordinal(n: u64) -> String {
    let words = cardinal(n);
    let (head, last) = match words.rfind([' ', '-']) {
        Some(at) => (&words[..=at], &words[at + 1..]),
        None => ("", words.as_str()),
    };
    let last = match last {
        "one" => "first".to_owned(),
        "two" => "second".to_owned(),
        "three" => "third".to_owned(),
        "five" => "fifth".to_owned(),
        "eight" => "eighth".to_owned(),
        "nine" => "ninth".to_owned(),
        "twelve" => "twelfth".to_owned(),
        other if other.ends_with('y') => format!("{}ieth", &other[..other.len() - 1]),
        other => format!("{other}th"),
    };
    format!("{head}{last}")
}

/// A year as it is said: 1984 nineteen eighty-four, 2005 two thousand
/// five, 1900 nineteen hundred, 2024 twenty twenty-four.
pub fn year(n: u64) -> String {
    if !(1000..10_000).contains(&n) || n % 1000 == 0 || (2000..2010).contains(&n) {
        return cardinal(n);
    }
    let (high, low) = (n / 100, n % 100);
    match low {
        0 => format!("{} hundred", cardinal(high)),
        1..=9 => format!("{} oh {}", cardinal(high), cardinal(low)),
        _ => format!("{} {}", cardinal(high), cardinal(low)),
    }
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

fn month(word: &str) -> Option<usize> {
    let lower = word.trim_end_matches('.').to_lowercase();
    if lower.len() < 3 {
        return None;
    }
    MONTHS.iter().position(|name| {
        name.to_lowercase().starts_with(&lower)
            && (lower.len() == 3 || name.to_lowercase() == lower)
    })
}

/// Digits in words, one at a time: after a decimal point.
fn digits(text: &str) -> String {
    text.chars()
        .filter_map(|d| d.to_digit(10))
        .map(|d| ONES[d as usize])
        .collect::<Vec<_>>()
        .join(" ")
}

/// A number as written - `1,234`, `3.14`, `-5` - in words.
fn number(text: &str) -> Option<String> {
    let (minus, text) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (whole, fraction) = match text.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (text, None),
    };
    let grouped = whole.contains(',');
    let whole_digits: String = whole.chars().filter(|c| *c != ',').collect();
    let mut words = if whole_digits.is_empty() {
        String::new()
    } else {
        let n: u64 = whole_digits.parse().ok()?;
        if fraction.is_none() && !grouped && whole_digits.len() == 4 && !minus {
            year(n)
        } else if whole_digits.len() > 1 && whole_digits.starts_with('0') {
            digits(&whole_digits)
        } else {
            cardinal(n)
        }
    };
    if let Some(fraction) = fraction.filter(|f| !f.is_empty()) {
        if !words.is_empty() {
            words.push(' ');
        }
        words.push_str("point ");
        words.push_str(&digits(fraction));
    }
    if minus {
        words = format!("minus {words}");
    }
    Some(words)
}

/// Money: `12.50` of `unit` (dollar, pound, euro) and its hundredths.
fn money(amount: &str, unit: (&str, &str, &str)) -> Option<String> {
    let (whole, cents) = match amount.split_once('.') {
        Some((whole, cents)) => (whole, cents),
        None => (amount, ""),
    };
    let whole: u64 = whole.replace(',', "").parse().unwrap_or(0);
    let cents: u64 = if cents.is_empty() {
        0
    } else if cents.len() <= 2 {
        format!("{cents:0<2}").parse().ok()?
    } else {
        return Some(format!("{} {}s", number(amount)?, unit.0));
    };
    let (one, many, hundredth) = unit;
    let main = format!(
        "{} {}",
        cardinal(whole),
        if whole == 1 { one } else { many }
    );
    let small = format!(
        "{} {}",
        cardinal(cents),
        if cents == 1 || hundredth == "pence" {
            hundredth.to_owned()
        } else {
            format!("{hundredth}s")
        }
    );
    Some(match (whole, cents) {
        (_, 0) => main,
        (0, _) => small,
        _ => format!("{main} and {small}"),
    })
}

/// Numbers, money, times and dates written out as words, so the rest of
/// the reading sees only words and marks.
pub fn normalize(text: &str) -> String {
    let text = text.replace(['’', '‘', 'ʼ'], "'").replace('\u{00a0}', " ");
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 16);
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        // Money: a currency sign before a number.
        if let Some(unit) = currency(c)
            && chars.get(index + 1).is_some_and(char::is_ascii_digit)
        {
            let (amount, end) = take_number(&chars, index + 1);
            let scale = scale_after(&chars, end);
            let said = match &scale {
                Some((word, _)) => {
                    format!("{} {word} {}s", number(&amount).unwrap_or_default(), unit.0)
                }
                None => money(&amount, unit).unwrap_or_default(),
            };
            space_before(&mut out);
            out.push_str(&said);
            index = scale.map_or(end, |(_, after)| after);
            continue;
        }
        let starts_number = c.is_ascii_digit()
            || (c == '-'
                && chars.get(index + 1).is_some_and(char::is_ascii_digit)
                && (index == 0 || chars[index - 1].is_whitespace()))
            || (c == '.'
                && chars.get(index + 1).is_some_and(char::is_ascii_digit)
                && (index == 0 || !chars[index - 1].is_alphanumeric()));
        if !starts_number || (index > 0 && chars[index - 1].is_ascii_digit()) {
            out.push(c);
            index += 1;
            continue;
        }
        // A clock time: 10:30, 9:05, 12:00.
        if let Some((said, end)) = clock(&chars, index) {
            space_before(&mut out);
            out.push_str(&said);
            index = end;
            continue;
        }
        // An ISO date: 2024-01-15.
        if let Some((said, end)) = iso_date(&chars, index) {
            space_before(&mut out);
            out.push_str(&said);
            index = end;
            continue;
        }
        let (written, end) = take_number(&chars, index);
        let rest: String = chars[end..]
            .iter()
            .take(2)
            .collect::<String>()
            .to_lowercase();
        let integer = !written.contains('.') && !written.starts_with('-');
        let value: Option<u64> = written.replace(',', "").parse().ok();
        // An ordinal: 1st, 22nd, 3rd, 4th.
        if integer
            && let Some(n) = value
            && ["st", "nd", "rd", "th"].contains(&rest.as_str())
            && !chars.get(end + 2).is_some_and(|c| c.is_alphanumeric())
        {
            space_before(&mut out);
            out.push_str(&ordinal(n));
            index = end + 2;
            continue;
        }
        // A day after its month: January 5, Jan. 5th.
        if integer
            && let Some(n) = value
            && (1..=31).contains(&n)
            && previous_word(&out).and_then(|word| month(&word)).is_some()
        {
            space_before(&mut out);
            out.push_str(&ordinal(n));
            index = end;
            continue;
        }
        // A day before its month: 5 January is the fifth of January.
        if integer
            && let Some(n) = value
            && (1..=31).contains(&n)
            && next_word(&chars, end)
                .and_then(|word| month(&word))
                .is_some()
        {
            space_before(&mut out);
            out.push_str(&format!("the {} of", ordinal(n)));
            index = end;
            continue;
        }
        let mut said = number(&written).unwrap_or_else(|| written.clone());
        if chars.get(end) == Some(&'%') {
            said.push_str(" percent");
            index = end + 1;
        } else {
            index = end;
        }
        space_before(&mut out);
        out.push_str(&said);
        // A number run into letters, `3D`, `mp3`: a space between.
        if chars.get(index).is_some_and(|c| c.is_alphabetic()) {
            out.push(' ');
        }
    }
    out
}

/// A space before a number's words where it was run onto a word.
fn space_before(out: &mut String) {
    if out.chars().last().is_some_and(char::is_alphabetic) {
        out.push(' ');
    }
}

/// The currency a sign stands for: the unit, its plural, and its
/// hundredth.
fn currency(c: char) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match c {
        '$' => ("dollar", "dollars", "cent"),
        '£' => ("pound", "pounds", "pence"),
        '€' => ("euro", "euros", "cent"),
        '¥' => ("yen", "yen", "sen"),
        '₹' => ("rupee", "rupees", "paisa"),
        _ => return None,
    })
}

/// A number as written from `start`: digits, with thousands commas and
/// one decimal point where digits follow each. Returns it and where it
/// ends.
fn take_number(chars: &[char], start: usize) -> (String, usize) {
    let mut end = start;
    let mut written = String::new();
    if chars.get(end) == Some(&'-') {
        written.push('-');
        end += 1;
    }
    let mut point = false;
    while end < chars.len() {
        let c = chars[end];
        let digit_after = chars.get(end + 1).is_some_and(char::is_ascii_digit);
        if c.is_ascii_digit() {
            written.push(c);
        } else if c == ','
            && !point
            && digit_after
            && chars.get(end + 3).is_some_and(char::is_ascii_digit)
            && !chars.get(end + 4).is_some_and(char::is_ascii_digit)
        {
            written.push(c);
        } else if c == '.' && !point && digit_after {
            point = true;
            written.push(c);
        } else {
            break;
        }
        end += 1;
    }
    (written, end)
}

/// `million`, `billion` and the like after a number: the word and where
/// it ends.
fn scale_after(chars: &[char], end: usize) -> Option<(String, usize)> {
    let word = next_word(chars, end)?;
    let lower = word.to_lowercase();
    if !["thousand", "million", "billion", "trillion"].contains(&lower.as_str()) {
        return None;
    }
    let start = (end..chars.len()).find(|&at| !chars[at].is_whitespace())?;
    Some((lower, start + word.chars().count()))
}

/// The word after `end`, past spaces.
fn next_word(chars: &[char], end: usize) -> Option<String> {
    let start = (end..chars.len()).find(|&at| !chars[at].is_whitespace())?;
    if start == end {
        return None;
    }
    let word: String = chars[start..]
        .iter()
        .take_while(|c| c.is_alphabetic() || **c == '.')
        .collect();
    (!word.is_empty()).then_some(word)
}

/// The last word written so far, with a space after it.
fn previous_word(out: &str) -> Option<String> {
    if !out.ends_with(' ') {
        return None;
    }
    out.trim_end()
        .rsplit(|c: char| !c.is_alphabetic() && c != '.')
        .next()
        .map(str::to_owned)
}

/// `H:MM` from `start`: ten thirty, nine oh five, twelve o'clock.
fn clock(chars: &[char], start: usize) -> Option<(String, usize)> {
    let hours: String = chars[start..]
        .iter()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let colon = start + hours.len();
    if hours.is_empty() || hours.len() > 2 || chars.get(colon) != Some(&':') {
        return None;
    }
    let minutes: String = chars[colon + 1..]
        .iter()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if minutes.len() != 2 {
        return None;
    }
    let (h, m): (u64, u64) = (hours.parse().ok()?, minutes.parse().ok()?);
    if h > 24 || m > 59 {
        return None;
    }
    let said = match m {
        0 => format!("{} o'clock", cardinal(h)),
        1..=9 => format!("{} oh {}", cardinal(h), cardinal(m)),
        _ => format!("{} {}", cardinal(h), cardinal(m)),
    };
    Some((said, colon + 3))
}

/// `YYYY-MM-DD` from `start`: January fifteenth, twenty twenty-four.
fn iso_date(chars: &[char], start: usize) -> Option<(String, usize)> {
    let text: String = chars[start..].iter().take(10).collect();
    let bytes = text.as_bytes();
    if text.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || chars.get(start + 10).is_some_and(char::is_ascii_digit)
    {
        return None;
    }
    let y: u64 = text[..4].parse().ok()?;
    let m: usize = text[5..7].parse().ok()?;
    let d: u64 = text[8..10].parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some((
        format!("{} {}, {}", MONTHS[m - 1], ordinal(d), year(y)),
        start + 10,
    ))
}

// ── By rule ──────────────────────────────────────────────────────────────

/// One sound the rules wrote, and whether it is a syllable's vowel.
struct Sound {
    ps: String,
    vowel: bool,
    /// A short vowel, reduced to schwa when unstressed.
    reducible: bool,
}

fn letter_vowel(c: u8) -> bool {
    matches!(c, b'a' | b'e' | b'i' | b'o' | b'u' | b'y')
}

/// A word no dictionary has, read by its spelling: American phonemes,
/// stress on its first syllable unless a suffix that takes the stress
/// before it ends the word, the other short vowels reduced.
pub fn spell(word: &str, british_side: bool) -> String {
    let lower: String = word
        .to_lowercase()
        .chars()
        .filter(char::is_ascii_alphabetic)
        .collect();
    if lower.is_empty() {
        return String::new();
    }
    let w = lower.as_bytes();
    let n = w.len();
    let at = |i: usize| -> u8 { if i < n { w[i] } else { 0 } };
    let rest = |i: usize| -> &str { &lower[i.min(n)..] };
    let mut sounds: Vec<Sound> = Vec::new();
    let consonant = |sounds: &mut Vec<Sound>, ps: &str| {
        sounds.push(Sound {
            ps: ps.to_owned(),
            vowel: false,
            reducible: false,
        })
    };
    let vowel = |sounds: &mut Vec<Sound>, ps: &str, reducible: bool| {
        sounds.push(Sound {
            ps: ps.to_owned(),
            vowel: true,
            reducible,
        })
    };
    // Whether the vowel letter at `i` is made long by a silent final e one
    // consonant on: `cake`, `theme`, `bike`.
    let magic_e = |i: usize| -> bool {
        i + 2 == n - 1 && w[n - 1] == b'e' && !letter_vowel(at(i + 1)) && at(i + 1) != b'r'
            || (i + 3 == n - 1
                && w[n - 1] == b'e'
                && matches!(&lower[i + 1..i + 3], "th" | "ch" | "ph" | "st"))
    };
    let vowels_before = |i: usize| w[..i].iter().any(|c| letter_vowel(*c));
    let mut i = 0;
    while i < n {
        let c = w[i];
        let r = rest(i);
        // Endings first.
        let ending = [
            ("tion", "ʃən"),
            (
                "sion",
                if i > 0 && letter_vowel(at(i.wrapping_sub(1))) {
                    "ʒən"
                } else {
                    "ʃən"
                },
            ),
            ("cious", "ʃəs"),
            ("tious", "ʃəs"),
            ("cial", "ʃəl"),
            ("tial", "ʃəl"),
            ("ture", "ʧəɹ"),
            ("eous", "iəs"),
            ("ious", "iəs"),
            ("ous", "əs"),
        ]
        .into_iter()
        .find(|(suffix, _)| {
            r.starts_with(suffix)
                && (r.len() == suffix.len()
                    || r[suffix.len()..] == *"s"
                    || r[suffix.len()..] == *"ly")
        });
        if let Some((suffix, ps)) = ending {
            let mut split = ps.char_indices();
            // The consonant part, then the vowel and what closes it.
            let first_vowel = split
                .find(|(_, ch)| is_vowel(*ch))
                .map_or(ps.len(), |(at, _)| at);
            if first_vowel > 0 {
                consonant(&mut sounds, &ps[..first_vowel]);
            }
            let tail = &ps[first_vowel..];
            let vowel_len = tail.chars().next().map_or(0, char::len_utf8);
            vowel(&mut sounds, &tail[..vowel_len], false);
            if tail.len() > vowel_len {
                consonant(&mut sounds, &tail[vowel_len..]);
            }
            i += suffix.len();
            continue;
        }
        if letter_vowel(c)
            && !(c == b'y'
                && (i == 0 || (i + 1 < n && letter_vowel(at(i + 1)) && at(i + 1) != b'y')))
        {
            // Vowel groups.
            let groups: &[(&str, &str, bool)] = &[
                ("eigh", "A", false),
                ("igh", "I", false),
                ("augh", "ɔ", false),
                ("ough", if at(i + 4) == b't' { "ɔ" } else { "O" }, false),
                ("air", "ɛɹ", false),
                ("ear", "ɪɹ", false),
                ("eer", "ɪɹ", false),
                ("oor", "ɔɹ", false),
                ("our", "ɔɹ", false),
                ("ee", "i", false),
                ("ea", "i", false),
                (
                    "ei",
                    if i > 0 && at(i - 1) == b'c' { "i" } else { "A" },
                    false,
                ),
                ("ey", if i + 2 == n { "i" } else { "A" }, false),
                ("ay", "A", false),
                ("ai", "A", false),
                ("oa", "O", false),
                ("oo", "u", false),
                ("ou", "W", false),
                ("ow", if i + 2 == n { "O" } else { "W" }, false),
                ("oi", "Y", false),
                ("oy", "Y", false),
                ("au", "ɔ", false),
                ("aw", "ɔ", false),
                ("ew", "u", false),
                ("eu", "ju", false),
                ("ue", "u", false),
                ("ui", "u", false),
                (
                    "ie",
                    if i + 2 == n && !vowels_before(i) {
                        "I"
                    } else {
                        "i"
                    },
                    false,
                ),
            ];
            if let Some((group, ps, reducible)) =
                groups.iter().find(|(group, _, _)| r.starts_with(group))
            {
                vowel(&mut sounds, ps, *reducible);
                i += group.len();
                continue;
            }
            // A final e is silent after another vowel: `cake`, `lane`;
            // alone it is long: `he`. `-le` after a consonant is a
            // syllable of its own.
            if c == b'e' && i + 1 == n {
                if !vowels_before(i) {
                    vowel(&mut sounds, "i", false);
                } else if i >= 2 && w[i - 1] == b'l' && !letter_vowel(w[i - 2]) {
                    // `-le`: the l was written already; a small schwa
                    // before it.
                    if let Some(last) = sounds.pop() {
                        vowel(&mut sounds, "ᵊ", false);
                        sounds.push(last);
                    }
                }
                i += 1;
                continue;
            }
            // `-es` and `-ed` after a stem's last consonant.
            if c == b'e' && i + 2 == n && vowels_before(i) {
                let prev = at(i - 1);
                if w[i + 1] == b's' {
                    if matches!(prev, b's' | b'z' | b'x')
                        || (i >= 2 && matches!(&lower[i - 2..i], "ch" | "sh"))
                        || prev == b'g'
                        || prev == b'c'
                    {
                        vowel(&mut sounds, "ᵻ", false);
                        consonant(&mut sounds, "z");
                    } else {
                        consonant(&mut sounds, "z");
                    }
                    i += 2;
                    continue;
                }
                if w[i + 1] == b'd' {
                    if matches!(prev, b't' | b'd') {
                        vowel(&mut sounds, "ᵻ", false);
                        consonant(&mut sounds, "d");
                    } else if matches!(prev, b'p' | b'k' | b's' | b'f' | b'x' | b'h')
                        || prev == b'c'
                    {
                        consonant(&mut sounds, "t");
                    } else {
                        consonant(&mut sounds, "d");
                    }
                    i += 2;
                    continue;
                }
            }
            // R-coloured vowels: `ar`, `or`, `er`, `ir`, `ur`, unless the r
            // starts the next syllable.
            if at(i + 1) == b'r' && !letter_vowel(at(i + 2)) {
                let ps = match c {
                    b'a' => "ɑɹ",
                    b'o' => "ɔɹ",
                    _ => "ɜɹ",
                };
                vowel(&mut sounds, ps, c != b'a' && c != b'o');
                i += 2;
                continue;
            }
            let long = magic_e(i);
            let ps = match (c, long) {
                (b'a', true) => "A",
                (b'a', false) => "æ",
                (b'e', true) => "i",
                (b'e', false) => "ɛ",
                (b'i', true) => "I",
                (b'i', false) => "ɪ",
                (b'o', true) => "O",
                (b'o', false) if i + 1 == n => "O",
                (b'o', false) => "ɑ",
                (b'u', true) => "u",
                (b'u', false) => "ʌ",
                (b'y', _) if i + 1 == n && vowels_before(i) => "i",
                (b'y', _) if i + 1 == n => "I",
                (b'y', true) => "I",
                _ => "ɪ",
            };
            let reducible = !long && matches!(ps, "æ" | "ɛ" | "ɑ" | "ʌ");
            vowel(&mut sounds, ps, reducible);
            i += 1;
            continue;
        }
        // Consonants.
        let next = at(i + 1);
        let soft = matches!(next, b'e' | b'i' | b'y');
        let groups: &[(&str, &str, bool)] = &[
            ("tch", "ʧ", true),
            ("dge", "ʤ", true),
            ("sch", "sk", true),
            ("chr", "kɹ", true),
            ("ch", "ʧ", true),
            ("sh", "ʃ", true),
            ("th", "θ", true),
            ("ph", "f", true),
            ("wh", "w", true),
            ("ck", "k", true),
            ("ng", "ŋ", true),
            ("nk", "ŋk", true),
            ("qu", "kw", true),
            ("kn", "n", i == 0),
            ("wr", "ɹ", i == 0),
            ("gn", "n", i == 0 || i + 2 == n),
            ("mb", "m", i + 2 == n),
            ("gh", if i == 0 { "ɡ" } else { "" }, true),
        ];
        if let Some((group, ps, _)) = groups
            .iter()
            .find(|(group, _, when)| *when && r.starts_with(group))
        {
            if !ps.is_empty() {
                consonant(&mut sounds, ps);
            }
            // `dge` keeps its e silent, as the group did.
            i += group.len();
            continue;
        }
        // A doubled consonant is one sound.
        if next == c && c != b'c' {
            i += 1;
            continue;
        }
        let ps = match c {
            b'c' if soft => "s",
            b'c' => "k",
            b'g' if soft
                && !(i == 0
                    && matches!(r, _ if r.starts_with("get") || r.starts_with("give") || r.starts_with("gir"))) =>
            {
                "ʤ"
            }
            b'g' => "ɡ",
            b'x' if i == 0 => "z",
            b'x' => "ks",
            b'j' => "ʤ",
            b'r' => "ɹ",
            b'y' => "j",
            b's' if i > 0
                && i + 1 < n
                && letter_vowel(at(i - 1))
                && letter_vowel(next)
                && at(i - 1) != b'y' =>
            {
                "z"
            }
            b's' if i + 1 == n
                && i > 0
                && !matches!(at(i - 1), b'p' | b't' | b'k' | b'f' | b'c') =>
            {
                "z"
            }
            b'b' => "b",
            b'd' => "d",
            b'f' => "f",
            b'h' => "h",
            b'k' => "k",
            b'l' => "l",
            b'm' => "m",
            b'n' => "n",
            b'p' => "p",
            b's' => "s",
            b't' => "t",
            b'v' => "v",
            b'w' => "w",
            b'z' => "z",
            b'q' => "k",
            _ => "",
        };
        if !ps.is_empty() {
            consonant(&mut sounds, ps);
        }
        i += 1;
    }
    let nuclei: Vec<usize> = (0..sounds.len()).filter(|&k| sounds[k].vowel).collect();
    if nuclei.is_empty() {
        return sounds.iter().map(|s| s.ps.as_str()).collect();
    }
    // Stress: before a suffix that draws it, else on the first syllable,
    // or the second after a prefix that seldom takes it.
    let drawing = [
        "tion", "sion", "cian", "ic", "ical", "ity", "ial", "ian", "ious", "eous", "ient", "ics",
    ];
    let stressed = if let Some(suffix) = drawing
        .iter()
        .find(|s| lower.ends_with(**s) && lower.len() > s.len() + 2)
    {
        let in_suffix = suffix
            .chars()
            .filter(|c| "aeiouy".contains(*c))
            .count()
            .clamp(1, 2);
        let syllables = if suffix.ends_with("ious")
            || suffix.ends_with("eous")
            || *suffix == "ial"
            || *suffix == "ian"
            || *suffix == "ient"
        {
            1
        } else {
            in_suffix
        };
        nuclei.len().saturating_sub(syllables + 1)
    } else if nuclei.len() >= 3
        && [
            "be", "de", "re", "pre", "un", "dis", "mis", "con", "com", "pro", "ex", "in", "im",
            "ad", "ob", "per",
        ]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
    {
        1
    } else {
        0
    };
    let mut out = String::new();
    for (k, sound) in sounds.iter().enumerate() {
        if let Some(position) = nuclei.iter().position(|&at| at == k) {
            if position == stressed {
                out.push(PRIMARY);
                out.push_str(&sound.ps);
                continue;
            }
            if sound.ps == "ɜɹ" {
                out.push_str("əɹ");
                continue;
            }
            if sound.reducible {
                out.push('ə');
                continue;
            }
        }
        out.push_str(&sound.ps);
    }
    if british_side { british(&out) } else { out }
}

/// American phonemes in the British dictionary's symbols, for words the
/// rules spelt: the r after a vowel dropped and the vowel lengthened, the
/// vowels of `cat`, `go` and `hot` as the British say them.
fn british(ps: &str) -> String {
    let chars: Vec<char> = ps.chars().collect();
    let mut out = String::with_capacity(ps.len());
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        let next = chars.get(index + 1).copied();
        let after = chars.get(index + 2).copied();
        let r_dropped = next == Some('ɹ') && !after.is_some_and(is_vowel);
        if r_dropped {
            let long = match c {
                'ɑ' => Some("ɑː"),
                'ɔ' => Some("ɔː"),
                'ɜ' => Some("ɜː"),
                'ɛ' => Some("ɛə"),
                'ɪ' => Some("ɪə"),
                'ʊ' => Some("ʊə"),
                'ə' => Some("ə"),
                _ => None,
            };
            if let Some(long) = long {
                out.push_str(long);
                index += 2;
                continue;
            }
        }
        match c {
            'æ' => out.push('a'),
            'O' => out.push('Q'),
            'ɑ' => out.push('ɒ'),
            'ᵻ' => out.push('ɪ'),
            'ɾ' | 'T' => out.push('t'),
            other => out.push(other),
        }
        index += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lexicon() -> Lexicon {
        Lexicon::of(
            false,
            &[
                ("hello", "həlˈO"),
                ("world", "wˈɜɹld"),
                ("the", "ði"),
                ("to", "tu"),
                ("dog", "dˈɔɡ"),
                ("walk", "wˈɔk"),
                ("run", "ɹˈʌn"),
                ("A", "ˈA"),
                ("I", "ˈI"),
                ("P", "pˈi"),
                ("U", "jˈu"),
                ("G", "ʤˈi"),
                ("apple", "ˈæpəl"),
                ("sun", "sˈʌn"),
                ("flower", "flˈWəɹ"),
                ("percent", "pəɹsˈɛnt"),
                ("fifty", "fˈɪfti"),
                ("twelve", "twˈɛlv"),
                ("dollars", "dˈɑləɹz"),
                ("and", "ænd"),
                ("cents", "sˈɛnts"),
            ],
        )
    }

    #[test]
    fn numbers_are_said_in_words() {
        assert_eq!(cardinal(0), "zero");
        assert_eq!(cardinal(21), "twenty-one");
        assert_eq!(cardinal(101), "one hundred one");
        assert_eq!(
            cardinal(1_234_567),
            "one million two hundred thirty-four thousand five hundred sixty-seven"
        );
        assert_eq!(ordinal(1), "first");
        assert_eq!(ordinal(22), "twenty-second");
        assert_eq!(ordinal(40), "fortieth");
        assert_eq!(ordinal(112), "one hundred twelfth");
        assert_eq!(year(1984), "nineteen eighty-four");
        assert_eq!(year(2005), "two thousand five");
        assert_eq!(year(1900), "nineteen hundred");
        assert_eq!(year(1905), "nineteen oh five");
        assert_eq!(year(2024), "twenty twenty-four");
        assert_eq!(
            normalize("It costs $12.50."),
            "It costs twelve dollars and fifty cents."
        );
        assert_eq!(normalize("£1"), "one pound");
        assert_eq!(normalize("$5 million"), "five million dollars");
        assert_eq!(normalize("50% off"), "fifty percent off");
        assert_eq!(normalize("the 21st time"), "the twenty-first time");
        assert_eq!(
            normalize("at 10:05 or 9:30"),
            "at ten oh five or nine thirty"
        );
        assert_eq!(normalize("at 3:00"), "at three o'clock");
        assert_eq!(normalize("in 1984"), "in nineteen eighty-four");
        assert_eq!(
            normalize("1,234 people"),
            "one thousand two hundred thirty-four people"
        );
        assert_eq!(normalize("pi is 3.14"), "pi is three point one four");
        assert_eq!(
            normalize("on January 5, 2024"),
            "on January fifth, twenty twenty-four"
        );
        assert_eq!(normalize("5 March"), "the fifth of March");
        assert_eq!(
            normalize("2024-01-15"),
            "January fifteenth, twenty twenty-four"
        );
        assert_eq!(normalize("-5 degrees"), "minus five degrees");
        assert_eq!(normalize("a 3D film"), "a three D film");
        assert_eq!(normalize("007"), "zero zero seven");
    }

    #[test]
    fn known_words_come_from_the_dictionary_with_their_weak_forms() {
        let lexicon = lexicon();
        assert_eq!(lexicon.phonemize("Hello, world!"), "həlˈO, wˈɜɹld!");
        assert_eq!(lexicon.phonemize("the apple"), "ði ˈæpəl");
        assert_eq!(lexicon.phonemize("the sun"), "ðə sˈʌn");
        assert_eq!(lexicon.phonemize("to run"), "tə ɹˈʌn");
        assert_eq!(lexicon.phonemize("to apple"), "tʊ ˈæpəl");
        assert_eq!(lexicon.phonemize("I"), "ˌI");
    }

    #[test]
    fn suffixes_are_read_through_their_stems() {
        let lexicon = lexicon();
        assert_eq!(lexicon.phonemize("dogs"), "dˈɔɡz");
        assert_eq!(lexicon.phonemize("walked"), "wˈɔkt");
        assert_eq!(lexicon.phonemize("walking"), "wˈɔkɪŋ");
        assert_eq!(lexicon.phonemize("running"), "ɹˈʌnɪŋ");
        assert_eq!(lexicon.phonemize("dog's"), "dˈɔɡz");
        assert_eq!(lexicon.phonemize("sunflower"), "sˈʌnflˌWəɹ");
    }

    #[test]
    fn acronyms_are_spelt_and_capitals_stressed() {
        let lexicon = lexicon();
        assert_eq!(lexicon.phonemize("GPU"), "ʤˌipˌijˈu");
        assert_eq!(lexicon.phonemize("HELLO"), "həlˈO");
    }

    #[test]
    fn unknown_words_are_spelt_by_rule() {
        for (word, ps) in [
            ("cake", "kˈAk"),
            ("bike", "bˈIk"),
            ("ship", "ʃˈɪp"),
            ("nation", "nˈæʃən"),
            ("blinter", "blˈɪntəɹ"),
            ("thrush", "θɹˈʌʃ"),
            ("knight", "nˈIt"),
            ("phone", "fˈOn"),
        ] {
            assert_eq!(spell(word, false), ps, "{word}");
        }
        assert!(
            spell("Kubernetes", false).starts_with("kˈʌ")
                || spell("Kubernetes", false).starts_with("kˈu")
        );
        assert_eq!(british("kˈɑɹ"), "kˈɑː");
        assert_eq!(british("kˈæt"), "kˈat");
    }

    #[test]
    fn marks_are_kept_as_pauses_and_quotes() {
        let lexicon = lexicon();
        assert_eq!(lexicon.phonemize("hello - world"), "həlˈO — wˈɜɹld");
        assert_eq!(lexicon.phonemize("“hello”"), "“həlˈO”");
        assert_eq!(lexicon.phonemize("hello... world"), "həlˈO... wˈɜɹld");
    }

    #[test]
    fn flaps_are_written_as_the_model_learned_them() {
        let lexicon = Lexicon::of(false, &[("butter", "bˈʌɾəɹ")]);
        assert_eq!(lexicon.phonemize("butter"), "bˈʌTəɹ");
    }

    /// The real dictionaries, where the model is installed.
    #[test]
    #[ignore = "needs the downloaded model"]
    fn the_real_dictionaries_read_a_paragraph() {
        let dir = crate::kokoro::tests::installed_dir();
        let lexicon = Lexicon::load(&dir, "us", false).expect("installed");
        let ps = lexicon.phonemize(
            "Concat is a video editor. On March 3rd, 2025, it cost $0 and read 1,200 words in 4.5 seconds.",
        );
        println!("{ps}");
        assert!(ps.contains("vˈɪdiO"));
    }
}
