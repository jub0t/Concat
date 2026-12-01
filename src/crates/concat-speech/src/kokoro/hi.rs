// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Hindi in the model's phonemes, read from Devanagari by rule.
//!
//! - Each consonant carries the inherent vowel `ə` unless a vowel sign or
//!   the virama follows it; the vowel signs and the independent vowels
//!   are read as written, long ones with `ː`.
//! - **Schwa deletion**: the inherent vowel is not said at the end of a
//!   word, nor inside one between a vowel and consonant on its left and a
//!   consonant and vowel on its right (`समझना` is `səməʤʰnaː`), taken from
//!   the end of the word back, as speakers drop it.
//! - Anusvara before a consonant is the nasal of that consonant's place,
//!   elsewhere it nasalises the vowel, as chandrabindu does; the nukta
//!   letters are the Persian and English sounds (`ज़` is `z`, `फ़` `f`).
//! - Stress on the heaviest syllable short of the last, the rightmost of
//!   equals, or on the last where it is long and closed.
//!
//! Numbers are said in Hindi words, grouped by lakh and crore. Weak spots:
//! a compound word's inner schwas follow the rule, not the compound's
//! parts; Latin letters in Hindi text are skipped.

use super::text;

const NUMBERS: [&str; 100] = [
    "शून्य",
    "एक",
    "दो",
    "तीन",
    "चार",
    "पाँच",
    "छह",
    "सात",
    "आठ",
    "नौ",
    "दस",
    "ग्यारह",
    "बारह",
    "तेरह",
    "चौदह",
    "पंद्रह",
    "सोलह",
    "सत्रह",
    "अठारह",
    "उन्नीस",
    "बीस",
    "इक्कीस",
    "बाईस",
    "तेईस",
    "चौबीस",
    "पच्चीस",
    "छब्बीस",
    "सत्ताईस",
    "अट्ठाईस",
    "उनतीस",
    "तीस",
    "इकतीस",
    "बत्तीस",
    "तैंतीस",
    "चौंतीस",
    "पैंतीस",
    "छत्तीस",
    "सैंतीस",
    "अड़तीस",
    "उनतालीस",
    "चालीस",
    "इकतालीस",
    "बयालीस",
    "तैंतालीस",
    "चौवालीस",
    "पैंतालीस",
    "छियालीस",
    "सैंतालीस",
    "अड़तालीस",
    "उनचास",
    "पचास",
    "इक्यावन",
    "बावन",
    "तिरपन",
    "चौवन",
    "पचपन",
    "छप्पन",
    "सत्तावन",
    "अट्ठावन",
    "उनसठ",
    "साठ",
    "इकसठ",
    "बासठ",
    "तिरसठ",
    "चौंसठ",
    "पैंसठ",
    "छियासठ",
    "सड़सठ",
    "अड़सठ",
    "उनहत्तर",
    "सत्तर",
    "इकहत्तर",
    "बहत्तर",
    "तिहत्तर",
    "चौहत्तर",
    "पचहत्तर",
    "छिहत्तर",
    "सतहत्तर",
    "अठहत्तर",
    "उन्यासी",
    "अस्सी",
    "इक्यासी",
    "बयासी",
    "तिरासी",
    "चौरासी",
    "पचासी",
    "छियासी",
    "सत्तासी",
    "अट्ठासी",
    "नवासी",
    "नब्बे",
    "इक्यानवे",
    "बानवे",
    "तिरानवे",
    "चौरानवे",
    "पचानवे",
    "छियानवे",
    "सत्तानवे",
    "अट्ठानवे",
    "निन्यानवे",
];

/// A whole number in Hindi words, grouped as India groups it: hundreds,
/// thousands, lakhs (10⁵) and crores (10⁷).
pub fn cardinal(n: u64) -> String {
    if n < 100 {
        return NUMBERS[n as usize].to_owned();
    }
    let mut parts = Vec::new();
    let mut rest = n;
    for (size, name) in [
        (10_000_000, "करोड़"),
        (100_000, "लाख"),
        (1000, "हज़ार"),
        (100, "सौ"),
    ] {
        if rest >= size {
            parts.push(format!("{} {name}", cardinal(rest / size)));
            rest %= size;
        }
    }
    if rest > 0 {
        parts.push(NUMBERS[rest as usize].to_owned());
    }
    parts.join(" ")
}

fn digits(text: &str) -> String {
    text.chars()
        .filter_map(|d| d.to_digit(10))
        .map(|d| NUMBERS[d as usize])
        .collect::<Vec<_>>()
        .join(" ")
}

/// Numbers, Devanagari digits among them, and the signs around them in
/// words.
pub fn normalize(text: &str) -> String {
    let text: String = text
        .chars()
        .map(|c| match c as u32 {
            0x0966..=0x096F => char::from_digit(c as u32 - 0x0966, 10).unwrap_or(c),
            _ => c,
        })
        .collect();
    let text = text::currency(&text, &[("₹", "रुपये"), ("$", "डॉलर")]);
    text::numbers(&text, ',', &['.'], |whole, fraction, percent| {
        let mut said = if whole.len() > 1 && whole.starts_with('0') {
            digits(whole)
        } else {
            whole
                .parse()
                .map(cardinal)
                .unwrap_or_else(|_| digits(whole))
        };
        if let Some(fraction) = fraction {
            said.push_str(" दशमलव ");
            said.push_str(&digits(fraction));
        }
        if percent {
            said.push_str(" प्रतिशत");
        }
        said
    })
}

/// A consonant letter's sound, and its place of articulation for an
/// anusvara before it: 1 velar, 2 palatal, 3 retroflex, 4 dental, 5
/// labial, 0 none.
fn consonant(c: char) -> Option<(&'static str, u8)> {
    Some(match c {
        'क' => ("k", 1),
        'ख' => ("kʰ", 1),
        'ग' => ("ɡ", 1),
        'घ' => ("ɡʰ", 1),
        'ङ' => ("ŋ", 1),
        'च' => ("ʧ", 2),
        'छ' => ("ʧʰ", 2),
        'ज' => ("ʤ", 2),
        'झ' => ("ʤʰ", 2),
        'ञ' => ("ɲ", 2),
        'ट' => ("ʈ", 3),
        'ठ' => ("ʈʰ", 3),
        'ड' => ("ɖ", 3),
        'ढ' => ("ɖʰ", 3),
        'ण' => ("ɳ", 3),
        'त' => ("t", 4),
        'थ' => ("tʰ", 4),
        'द' => ("d", 4),
        'ध' => ("dʰ", 4),
        'न' => ("n", 4),
        'प' => ("p", 5),
        'फ' => ("pʰ", 5),
        'ब' => ("b", 5),
        'भ' => ("bʰ", 5),
        'म' => ("m", 5),
        'य' => ("j", 0),
        'र' => ("r", 0),
        'ल' => ("l", 0),
        'व' => ("ʋ", 0),
        'श' => ("ʃ", 0),
        'ष' => ("ʃ", 0),
        'स' => ("s", 0),
        'ह' => ("h", 0),
        '\u{0958}' => ("q", 1),
        '\u{0959}' => ("x", 1),
        '\u{095A}' => ("ɣ", 1),
        '\u{095B}' => ("z", 0),
        '\u{095C}' => ("ɽ", 3),
        '\u{095D}' => ("ɽʰ", 3),
        '\u{095E}' => ("f", 5),
        '\u{095F}' => ("j", 0),
        _ => return None,
    })
}

/// The nukta form of a consonant written as the letter and the nukta
/// sign.
fn with_nukta(c: char) -> Option<&'static str> {
    Some(match c {
        'क' => "q",
        'ख' => "x",
        'ग' => "ɣ",
        'ज' => "z",
        'ड' => "ɽ",
        'ढ' => "ɽʰ",
        'फ' => "f",
        'य' => "j",
        _ => return None,
    })
}

/// An independent vowel letter's sound.
fn vowel(c: char) -> Option<&'static str> {
    Some(match c {
        'अ' => "ə",
        'आ' => "aː",
        'इ' => "ɪ",
        'ई' => "iː",
        'उ' => "ʊ",
        'ऊ' => "uː",
        'ऋ' => "rɪ",
        'ए' => "eː",
        'ऐ' => "ɛː",
        'ओ' => "oː",
        'औ' => "ɔː",
        'ऑ' => "ɔ",
        'ऍ' => "ɛ",
        _ => return None,
    })
}

/// A vowel sign's sound.
fn sign(c: char) -> Option<&'static str> {
    Some(match c {
        'ा' => "aː",
        'ि' => "ɪ",
        'ी' => "iː",
        'ु' => "ʊ",
        'ू' => "uː",
        'ृ' => "rɪ",
        'े' => "eː",
        'ै' => "ɛː",
        'ो' => "oː",
        'ौ' => "ɔː",
        'ॉ' => "ɔ",
        'ॅ' => "ɛ",
        _ => return None,
    })
}

const VIRAMA: char = '्';
const NUKTA: char = '़';
const ANUSVARA: char = 'ं';
const CANDRABINDU: char = 'ँ';
const VISARGA: char = 'ः';

/// One sound of a word: a consonant, or a vowel - the inherent one marked
/// as such, since only it can be dropped.
#[derive(Clone, Debug)]
struct Sound {
    ps: String,
    vowel: bool,
    inherent: bool,
    nasal: bool,
    place: u8,
}

/// One word in phonemes.
pub fn word(word: &str) -> String {
    let chars: Vec<char> = word.chars().collect();
    let mut sounds: Vec<Sound> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if let Some(ps) = vowel(c) {
            sounds.push(Sound {
                ps: ps.to_owned(),
                vowel: true,
                inherent: false,
                nasal: false,
                place: 0,
            });
            i += 1;
            continue;
        }
        if let Some((mut ps, place)) = consonant(c).map(|(ps, place)| (ps.to_owned(), place)) {
            i += 1;
            if chars.get(i) == Some(&NUKTA) {
                if let Some(nukta) = with_nukta(c) {
                    ps = nukta.to_owned();
                }
                i += 1;
            }
            sounds.push(Sound {
                ps,
                vowel: false,
                inherent: false,
                nasal: false,
                place,
            });
            match chars.get(i).copied() {
                Some(VIRAMA) => i += 1,
                Some(next) if sign(next).is_some() => {
                    sounds.push(Sound {
                        ps: sign(next).unwrap_or_default().to_owned(),
                        vowel: true,
                        inherent: false,
                        nasal: false,
                        place: 0,
                    });
                    i += 1;
                }
                _ => sounds.push(Sound {
                    ps: "ə".to_owned(),
                    vowel: true,
                    inherent: true,
                    nasal: false,
                    place: 0,
                }),
            }
            continue;
        }
        match c {
            ANUSVARA | CANDRABINDU => {
                if let Some(last) = sounds.iter_mut().rev().find(|s| s.vowel) {
                    last.nasal = true;
                    if c == ANUSVARA {
                        // Marked, to be turned into the next consonant's
                        // nasal below where one follows.
                        last.place = 9;
                    }
                }
            }
            VISARGA => sounds.push(Sound {
                ps: "h".to_owned(),
                vowel: false,
                inherent: false,
                nasal: false,
                place: 0,
            }),
            _ => {}
        }
        i += 1;
    }
    // Schwa deletion, from the end back.
    let syllables = sounds.iter().filter(|s| s.vowel).count();
    if let Some(last) = sounds.last()
        && last.inherent
        && syllables > 1
        && !last.nasal
    {
        sounds.pop();
    }
    let mut k = sounds.len();
    while k > 0 {
        k -= 1;
        if !sounds[k].inherent || sounds[k].nasal {
            continue;
        }
        let vowel_at = |j: Option<usize>| j.and_then(|j| sounds.get(j)).is_some_and(|s| s.vowel);
        let consonant_at =
            |j: Option<usize>| j.and_then(|j| sounds.get(j)).is_some_and(|s| !s.vowel);
        let deletable = k >= 2
            && consonant_at(Some(k - 1))
            && vowel_at(Some(k - 2))
            && consonant_at(Some(k + 1))
            && vowel_at(Some(k + 2));
        if deletable {
            sounds.remove(k);
        }
    }
    // Anusvara: the nasal of the next consonant's place, else a nasal
    // vowel.
    let mut out_sounds: Vec<(String, bool)> = Vec::new();
    for (k, sound) in sounds.iter().enumerate() {
        if sound.vowel && sound.nasal {
            let next_place = sounds
                .get(k + 1)
                .filter(|next| !next.vowel)
                .map(|next| next.place)
                .unwrap_or(0);
            let nasal = match (sound.place, next_place) {
                (9, 1) => Some("ŋ"),
                (9, 2) => Some("ɲ"),
                (9, 3) => Some("ɳ"),
                (9, 4) => Some("n"),
                (9, 5) => Some("m"),
                _ => None,
            };
            match nasal {
                Some(nasal) => {
                    out_sounds.push((sound.ps.clone(), true));
                    out_sounds.push((nasal.to_owned(), false));
                }
                None => {
                    // The tilde goes on the vowel, before its length mark.
                    let ps = match sound.ps.strip_suffix('ː') {
                        Some(short) => format!("{short}\u{0303}ː"),
                        None => format!("{}\u{0303}", sound.ps),
                    };
                    out_sounds.push((ps, true));
                }
            }
        } else {
            out_sounds.push((sound.ps.clone(), sound.vowel));
        }
    }
    // Stress: the heaviest syllable short of the last, the rightmost of
    // equals; a long vowel or a closed syllable is heavy.
    let nuclei: Vec<usize> = (0..out_sounds.len()).filter(|&k| out_sounds[k].1).collect();
    let weight = |k: usize| -> u8 {
        let long = out_sounds[k].0.contains('ː') || out_sounds[k].0.contains('\u{0303}');
        let closed = out_sounds.get(k + 1).is_some_and(|s| !s.1)
            && out_sounds.get(k + 2).is_none_or(|s| !s.1);
        u8::from(long) * 2 + u8::from(closed)
    };
    let stressed = if nuclei.len() <= 1 {
        nuclei.first().copied()
    } else {
        // The last syllable only where it is long and closed: `ज़रूर`.
        let last = nuclei[nuclei.len() - 1];
        let candidates: Vec<usize> = nuclei[..nuclei.len() - 1]
            .iter()
            .copied()
            .chain((weight(last) == 3).then_some(last))
            .collect();
        let best = candidates.iter().map(|&k| weight(k)).max().unwrap_or(0);
        candidates
            .iter()
            .rev()
            .find(|&&k| weight(k) == best)
            .copied()
    };
    let mut out = String::new();
    for (k, (ps, _)) in out_sounds.iter().enumerate() {
        if Some(k) == stressed {
            out.push('ˈ');
        }
        out.push_str(ps);
    }
    out
}

/// Hindi text in phonemes.
pub fn phonemize(text: &str) -> String {
    let text = normalize(text);
    text::join(&text::tokenize(&text), |token| {
        token
            .split('-')
            .filter(|part| !part.is_empty())
            .map(word)
            .filter(|ps| !ps.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_read_with_their_schwas_dropped() {
        for (text, ps) in [
            ("भारत", "bʰˈaːrət"),
            ("कमला", "kˈəmlaː"),
            ("समझना", "səmˈəʤʰnaː"),
            ("नमस्ते", "nəmˈəsteː"),
            ("हिंदी", "hˈɪndiː"),
            ("माँ", "mˈa\u{0303}ː"),
            ("ज़रूर", "zərˈuːr"),
            ("खाना", "kʰˈaːnaː"),
            ("घर", "ɡʰˈər"),
        ] {
            assert_eq!(word(text), ps, "{text}");
        }
    }

    #[test]
    fn numbers_are_said_in_hindi() {
        assert_eq!(cardinal(21), "इक्कीस");
        assert_eq!(cardinal(105), "एक सौ पाँच");
        assert_eq!(cardinal(250_000), "दो लाख पचास हज़ार");
        assert_eq!(normalize("५ रुपये"), "पाँच रुपये");
    }

    #[test]
    fn the_danda_ends_a_sentence() {
        assert!(phonemize("घर।").ends_with('.'));
    }
}
