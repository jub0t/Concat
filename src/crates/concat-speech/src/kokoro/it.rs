// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Italian in the model's phonemes, by rule.
//!
//! - `c` and `g` soften before e and i (`ʧ`, `ʤ`), an `i` after them only
//!   marking it before another vowel (`ciao`, `giorno`); `ch` and `gh` are
//!   hard; `gli` is `ʎ`, `gn` `ɲ`, `sc` before e and i `ʃ`.
//! - Doubled consonants are said long, as written; `s` between vowels is
//!   voiced; `z` is `ʦ`, voiced at the start of a word.
//! - Stress on a written accent (always on the last vowel), else on the
//!   last but one, or the one before it for the endings that usually take
//!   it there (`-abile`, a verb's `-ono`, `-ico` in a long word).
//!
//! Numbers are said in words. Weak spots: whether a stressed e or o is
//! open is not written, and the closed sound is read where no accent says
//! otherwise; a word stressed further back than its ending suggests is
//! read on its last but one.

use super::text;

const ONES: [&str; 20] = [
    "zero",
    "uno",
    "due",
    "tre",
    "quattro",
    "cinque",
    "sei",
    "sette",
    "otto",
    "nove",
    "dieci",
    "undici",
    "dodici",
    "tredici",
    "quattordici",
    "quindici",
    "sedici",
    "diciassette",
    "diciotto",
    "diciannove",
];
const TENS: [&str; 10] = [
    "",
    "",
    "venti",
    "trenta",
    "quaranta",
    "cinquanta",
    "sessanta",
    "settanta",
    "ottanta",
    "novanta",
];

/// A whole number in words, written as Italian writes it, as one word up
/// to the thousands: 23 is ventitré, 1998 millenovecentonovantotto.
pub fn cardinal(n: u64) -> String {
    match n {
        0..=19 => ONES[n as usize].to_owned(),
        20..=99 => {
            let (tens, ones) = (n / 10, n % 10);
            let head = TENS[tens as usize];
            match ones {
                0 => head.to_owned(),
                // venti + uno is ventuno, + otto ventotto.
                1 | 8 => format!("{}{}", &head[..head.len() - 1], ONES[ones as usize]),
                3 => format!("{head}tré"),
                _ => format!("{head}{}", ONES[ones as usize]),
            }
        }
        100..=999 => {
            let (hundreds, rest) = (n / 100, n % 100);
            let head = if hundreds == 1 {
                "cento".to_owned()
            } else {
                format!("{}cento", ONES[hundreds as usize])
            };
            if rest == 0 {
                head
            } else if rest / 10 == 8 {
                // cento + ottanta is centottanta.
                format!("{}{}", &head[..head.len() - 1], cardinal(rest))
            } else {
                format!("{head}{}", cardinal(rest))
            }
        }
        1_000..=999_999 => {
            let (thousands, rest) = (n / 1000, n % 1000);
            let head = if thousands == 1 {
                "mille".to_owned()
            } else {
                format!("{}mila", cardinal(thousands))
            };
            if rest == 0 {
                head
            } else {
                format!("{head}{}", cardinal(rest))
            }
        }
        1_000_000..=999_999_999_999 => {
            let (millions, rest) = (n / 1_000_000, n % 1_000_000);
            let head = if millions == 1 {
                "un milione".to_owned()
            } else {
                format!("{} milioni", cardinal(millions))
            };
            if rest == 0 {
                head
            } else {
                format!("{head} {}", cardinal(rest))
            }
        }
        _ => digits(&n.to_string()),
    }
}

fn digits(text: &str) -> String {
    text.chars()
        .filter_map(|d| d.to_digit(10))
        .map(|d| ONES[d as usize])
        .collect::<Vec<_>>()
        .join(" ")
}

/// Numbers and the signs around them in words.
pub fn normalize(text: &str) -> String {
    let text = text::currency(text, &[("€", "euro"), ("$", "dollari")]);
    text::numbers(&text, '.', &[',', '.'], |whole, fraction, percent| {
        let mut said = if whole.len() > 1 && whole.starts_with('0') {
            digits(whole)
        } else {
            whole
                .parse()
                .map(cardinal)
                .unwrap_or_else(|_| digits(whole))
        };
        if let Some(fraction) = fraction {
            said.push_str(" virgola ");
            said.push_str(
                &fraction
                    .parse()
                    .map(cardinal)
                    .unwrap_or_else(|_| digits(fraction)),
            );
        }
        if percent {
            said.push_str(" per cento");
        }
        said
    })
}

/// The short words read without a stress of their own.
const CLITICS: &[&str] = &[
    "il", "lo", "la", "i", "gli", "le", "l", "un", "uno", "una", "di", "a", "da", "in", "con",
    "su", "per", "tra", "fra", "e", "o", "ma", "che", "se", "mi", "ti", "si", "ci", "vi", "ne",
    "del", "della", "dei", "delle", "al", "alla", "nel", "nella", "sul", "sulla", "non",
];

/// Endings that put the stress two syllables from the end.
const BACK: &[&str] = &[
    "abile", "ibile", "abili", "ibili", "evole", "issimo", "issima", "ono",
];

/// Endings that put it there in a word of four syllables or more:
/// `politico`, `magnifica`.
const BACK_LONG: &[&str] = &["ico", "ica", "ici", "iche"];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Vowel,
    Glide,
    Consonant,
}

struct Seg {
    ps: &'static str,
    kind: Kind,
    accent: bool,
}

fn vowel_of(c: char) -> Option<(&'static str, bool)> {
    Some(match c {
        'a' => ("a", false),
        'e' => ("e", false),
        'i' | 'ï' => ("i", false),
        'o' => ("o", false),
        'u' | 'ü' => ("u", false),
        'à' | 'á' => ("a", true),
        'è' => ("ɛ", true),
        'é' => ("e", true),
        'ì' | 'í' => ("i", true),
        'ò' => ("ɔ", true),
        'ó' => ("o", true),
        'ù' | 'ú' => ("u", true),
        _ => return None,
    })
}

fn front(c: char) -> bool {
    matches!(c, 'e' | 'i' | 'è' | 'é' | 'ì' | 'í')
}

fn is_vowel_letter(c: char) -> bool {
    vowel_of(c).is_some()
}

/// One word in phonemes.
pub fn word(word: &str) -> String {
    let lower: Vec<char> = word.to_lowercase().chars().collect();
    let n = lower.len();
    let at = |i: usize| -> char { lower.get(i).copied().unwrap_or(' ') };
    let mut segs: Vec<Seg> = Vec::new();
    let consonant = |segs: &mut Vec<Seg>, ps: &'static str| {
        segs.push(Seg {
            ps,
            kind: Kind::Consonant,
            accent: false,
        })
    };
    let mut i = 0;
    while i < n {
        let c = lower[i];
        let next = at(i + 1);
        if let Some((ps, accent)) = vowel_of(c) {
            segs.push(Seg {
                ps,
                kind: Kind::Vowel,
                accent,
            });
            i += 1;
            continue;
        }
        // A doubled consonant is said long: its first half here.
        let doubled = next == c && c != 'h';
        // `ci`, `gi`, `sci` and `gli` before a vowel: the i only marks the
        // sound before it, unless it carries the accent.
        let silent_i = |k: usize| at(k) == 'i' && is_vowel_letter(at(k + 1)) && k + 1 < n;
        match c {
            'c' if next == 'h' => {
                consonant(&mut segs, "k");
                i += 2;
            }
            'c' if doubled && front(at(i + 2)) => {
                consonant(&mut segs, "t");
                i += 1;
            }
            'c' if front(next) => {
                consonant(&mut segs, "ʧ");
                i += if silent_i(i + 1) { 2 } else { 1 };
            }
            'g' if next == 'h' => {
                consonant(&mut segs, "ɡ");
                i += 2;
            }
            'g' if next == 'l' && at(i + 2) == 'i' && i + 2 < n => {
                consonant(&mut segs, "ʎ");
                i += if silent_i(i + 2) { 3 } else { 2 };
            }
            'g' if next == 'n' => {
                consonant(&mut segs, "ɲ");
                i += 2;
            }
            'g' if doubled && front(at(i + 2)) => {
                consonant(&mut segs, "d");
                i += 1;
            }
            'g' if front(next) => {
                consonant(&mut segs, "ʤ");
                i += if silent_i(i + 1) { 2 } else { 1 };
            }
            's' if next == 'c' && front(at(i + 2)) => {
                consonant(&mut segs, "ʃ");
                i += if silent_i(i + 2) { 3 } else { 2 };
            }
            's' if next == 'c' && at(i + 2) == 'h' => {
                consonant(&mut segs, "s");
                consonant(&mut segs, "k");
                i += 3;
            }
            'q' => {
                consonant(&mut segs, "k");
                i += 1;
            }
            'h' => i += 1,
            _ => {
                let ps = match c {
                    'b' => "b",
                    'c' | 'k' => "k",
                    'd' => "d",
                    'f' => "f",
                    'g' => "ɡ",
                    'j' => "j",
                    'l' => "l",
                    'm' => "m",
                    'n' if matches!(next, 'c' | 'g' | 'q') && !front(at(i + 2)) => "ŋ",
                    'n' => "n",
                    'p' => "p",
                    'r' => "r",
                    's' if !doubled
                        && ((i > 0 && is_vowel_letter(at(i - 1)) && is_vowel_letter(next))
                            || matches!(next, 'b' | 'd' | 'g' | 'l' | 'm' | 'n' | 'r' | 'v')) =>
                    {
                        "z"
                    }
                    's' => "s",
                    't' => "t",
                    'v' => "v",
                    'w' => "w",
                    'x' => "ks",
                    'y' => "i",
                    'z' if i == 0 => "ʣ",
                    'z' => "ʦ",
                    _ => "",
                };
                if !ps.is_empty() {
                    consonant(&mut segs, ps);
                }
                i += 1;
            }
        }
    }
    // An unstressed i or u before another vowel glides: `piano`, `uomo`,
    // `guerra`.
    for k in 0..segs.len() {
        let next_vowel = segs.get(k + 1).is_some_and(|seg| seg.kind == Kind::Vowel);
        if segs[k].kind == Kind::Vowel
            && !segs[k].accent
            && next_vowel
            && matches!(segs[k].ps, "i" | "u")
        {
            segs[k].kind = Kind::Glide;
            segs[k].ps = if segs[k].ps == "i" { "j" } else { "w" };
        }
    }
    let nuclei: Vec<usize> = (0..segs.len())
        .filter(|&k| segs[k].kind == Kind::Vowel)
        .collect();
    let accented = nuclei.iter().position(|&k| segs[k].accent);
    let text: String = lower.iter().collect();
    let back = (nuclei.len() >= 3 && BACK.iter().any(|ending| text.ends_with(ending)))
        || (nuclei.len() >= 4 && BACK_LONG.iter().any(|ending| text.ends_with(ending)));
    let stress = if accented.is_none() && back {
        nuclei.len() - 3
    } else {
        text::stressed(nuclei.len(), accented, true)
    };
    let unstressed = accented.is_none() && nuclei.len() <= 2 && CLITICS.contains(&text.as_str());
    let mut out = String::new();
    for (k, seg) in segs.iter().enumerate() {
        if seg.kind == Kind::Vowel && !unstressed && nuclei.get(stress) == Some(&k) {
            out.push('ˈ');
        }
        out.push_str(seg.ps);
    }
    out
}

/// Italian text in phonemes. An elided article or preposition (`l'amico`,
/// `dell'anno`) is read with the word it leans on.
pub fn phonemize(text: &str) -> String {
    let text = normalize(text);
    text::join(&text::tokenize(&text), |token| {
        token
            .split('-')
            .filter(|part| !part.is_empty())
            .map(|part| part.split('\'').map(word).collect::<String>())
            .collect::<Vec<_>>()
            .join(" ")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_spelt_and_stressed() {
        for (text, ps) in [
            ("ciao", "ʧˈao"),
            ("giorno", "ʤˈorno"),
            ("chiesa", "kjˈeza"),
            ("bello", "bˈello"),
            ("figlio", "fˈiʎo"),
            ("gnocchi", "ɲˈokki"),
            ("pesce", "pˈeʃe"),
            ("scherzo", "skˈerʦo"),
            ("città", "ʧittˈa"),
            ("perché", "perkˈe"),
            ("cappuccino", "kapputʧˈino"),
            ("piano", "pjˈano"),
            ("zero", "ʣˈero"),
            ("politico", "polˈitiko"),
            ("amico", "amˈiko"),
            ("vengono", "vˈeŋɡono"),
            ("il", "il"),
            ("casa", "kˈaza"),
        ] {
            assert_eq!(word(text), ps, "{text}");
        }
    }

    #[test]
    fn numbers_are_said() {
        assert_eq!(cardinal(21), "ventuno");
        assert_eq!(cardinal(23), "ventitré");
        assert_eq!(cardinal(28), "ventotto");
        assert_eq!(cardinal(180), "centottanta");
        assert_eq!(cardinal(1998), "millenovecentonovantotto");
        assert_eq!(cardinal(2_000), "duemila");
        assert_eq!(cardinal(1_000_000), "un milione");
        assert_eq!(normalize("Il 50%"), "Il cinquanta per cento");
    }

    #[test]
    fn an_elided_article_is_read_with_its_word() {
        assert_eq!(phonemize("l'amico!"), "lamˈiko!");
    }
}
