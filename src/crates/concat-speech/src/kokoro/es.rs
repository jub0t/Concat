// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Spanish in the model's phonemes, by rule: Spanish is spelt as it is
//! said, so the letters, their neighbours and the stress rules are the
//! whole of it.
//!
//! - Castilian consonants, as the voices were trained on: `c` before e
//!   and i and `z` are `θ`, `j` and soft `g` are `x`, `ll` is `ʎ`.
//! - `b`, `d` and `g` soften between vowels (`β`, `ð`, `ɣ`); `r` trills
//!   at the start of a word, after `l`, `n` or `s`, and doubled.
//! - Unstressed `i` and `u` beside another vowel glide (`bien` is one
//!   syllable); a written accent breaks the glide and takes the stress.
//! - Stress on the written accent, else on the last but one syllable of
//!   a word ending in a vowel, `n` or `s`, else on the last; the short
//!   words that lean on the next (`el`, `de`, `que`) unstressed.
//!
//! Numbers are said in words, to the millions, with the comma as the
//! decimal mark. Weak spots: words borrowed from English are read as
//! Spanish spelling would have them.

use super::text;

const ONES: [&str; 30] = [
    "cero",
    "uno",
    "dos",
    "tres",
    "cuatro",
    "cinco",
    "seis",
    "siete",
    "ocho",
    "nueve",
    "diez",
    "once",
    "doce",
    "trece",
    "catorce",
    "quince",
    "dieciséis",
    "diecisiete",
    "dieciocho",
    "diecinueve",
    "veinte",
    "veintiuno",
    "veintidós",
    "veintitrés",
    "veinticuatro",
    "veinticinco",
    "veintiséis",
    "veintisiete",
    "veintiocho",
    "veintinueve",
];
const TENS: [&str; 10] = [
    "",
    "",
    "",
    "treinta",
    "cuarenta",
    "cincuenta",
    "sesenta",
    "setenta",
    "ochenta",
    "noventa",
];
const HUNDREDS: [&str; 10] = [
    "",
    "ciento",
    "doscientos",
    "trescientos",
    "cuatrocientos",
    "quinientos",
    "seiscientos",
    "setecientos",
    "ochocientos",
    "novecientos",
];

/// A whole number in words: 21 is veintiuno, 100 cien, 1.000.000 un
/// millón.
pub fn cardinal(n: u64) -> String {
    match n {
        0..=29 => ONES[n as usize].to_owned(),
        30..=99 => {
            let (tens, ones) = (n / 10, n % 10);
            if ones == 0 {
                TENS[tens as usize].to_owned()
            } else {
                format!("{} y {}", TENS[tens as usize], ONES[ones as usize])
            }
        }
        100 => "cien".to_owned(),
        101..=999 => {
            let rest = n % 100;
            let head = HUNDREDS[(n / 100) as usize];
            if rest == 0 {
                head.to_owned()
            } else {
                format!("{head} {}", cardinal(rest))
            }
        }
        1_000..=999_999 => {
            let (thousands, rest) = (n / 1000, n % 1000);
            let head = if thousands == 1 {
                "mil".to_owned()
            } else {
                format!("{} mil", apocope(&cardinal(thousands)))
            };
            if rest == 0 {
                head
            } else {
                format!("{head} {}", cardinal(rest))
            }
        }
        1_000_000..=999_999_999_999 => {
            let (millions, rest) = (n / 1_000_000, n % 1_000_000);
            let head = if millions == 1 {
                "un millón".to_owned()
            } else {
                format!("{} millones", apocope(&cardinal(millions)))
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

/// `uno` before a noun is `un`: veintiún mil, un millón.
fn apocope(words: &str) -> String {
    if let Some(head) = words.strip_suffix("veintiuno") {
        format!("{head}veintiún")
    } else if let Some(head) = words.strip_suffix("uno") {
        format!("{head}un")
    } else {
        words.to_owned()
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
    let text = text::currency(text, &[("€", "euros"), ("$", "dólares")]);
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
            said.push_str(" coma ");
            said.push_str(
                &fraction
                    .parse()
                    .map(cardinal)
                    .unwrap_or_else(|_| digits(fraction)),
            );
        }
        if percent {
            said.push_str(" por ciento");
        }
        said
    })
}

/// The short words read without a stress of their own.
const CLITICS: &[&str] = &[
    "el", "la", "los", "las", "lo", "le", "les", "de", "del", "al", "a", "en", "con", "por", "y",
    "e", "o", "u", "que", "se", "me", "te", "nos", "os", "mi", "mis", "tu", "tus", "su", "sus",
    "un", "una", "unos", "unas", "sin", "pero", "mas", "si", "ni", "como", "cuando", "para",
];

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
        'i' => ("i", false),
        'o' => ("o", false),
        'u' | 'ü' => ("u", false),
        'á' => ("a", true),
        'é' => ("e", true),
        'í' => ("i", true),
        'ó' => ("o", true),
        'ú' => ("u", true),
        _ => return None,
    })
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
    let mut i = 0;
    while i < n {
        let c = lower[i];
        let next = at(i + 1);
        let front = matches!(next, 'e' | 'i' | 'é' | 'í');
        if let Some((ps, accent)) = vowel_of(c) {
            segs.push(Seg {
                ps,
                kind: Kind::Vowel,
                accent,
            });
            i += 1;
            continue;
        }
        let (ps, step): (&'static str, usize) = match c {
            'c' if next == 'h' => ("ʧ", 2),
            'c' if front => ("θ", 1),
            'c' => ("k", 1),
            'l' if next == 'l' => ("ʎ", 2),
            'r' if next == 'r' => ("r", 2),
            'r' if i == 0 || matches!(at(i.wrapping_sub(1)), 'l' | 'n' | 's') => ("r", 1),
            'r' => ("ɾ", 1),
            'q' if next == 'u' => ("k", 2),
            'q' => ("k", 1),
            'g' if next == 'u' && matches!(at(i + 2), 'e' | 'i' | 'é' | 'í') => ("ɡ", 2),
            'g' if front => ("x", 1),
            'g' => ("ɡ", 1),
            'j' => ("x", 1),
            'z' => ("θ", 1),
            'ñ' => ("ɲ", 1),
            'h' => ("", 1),
            'v' | 'b' => ("b", 1),
            'w' => ("w", 1),
            'x' if i == 0 => ("s", 1),
            'x' => ("ks", 1),
            'y' if i + 1 == n || !is_vowel_letter(next) => {
                segs.push(Seg {
                    ps: "i",
                    kind: Kind::Vowel,
                    accent: false,
                });
                i += 1;
                continue;
            }
            'y' => ("ʝ", 1),
            'k' => ("k", 1),
            'd' => ("d", 1),
            'f' => ("f", 1),
            'l' => ("l", 1),
            'm' => ("m", 1),
            'n' => ("n", 1),
            'p' => ("p", 1),
            's' => ("s", 1),
            't' => ("t", 1),
            'ç' => ("θ", 1),
            _ => ("", 1),
        };
        if !ps.is_empty() {
            segs.push(Seg {
                ps,
                kind: Kind::Consonant,
                accent: false,
            });
        }
        i += step;
    }
    // Glides: an unaccented i or u beside another vowel - before it
    // (`bien`, `cuatro`), after it (`aire`, `auto`), and the first of `iu`
    // and `ui` (`ciudad`, `muy`).
    let vowel: Vec<bool> = segs.iter().map(|seg| seg.kind == Kind::Vowel).collect();
    let high = |seg: &Seg| seg.kind == Kind::Vowel && !seg.accent && matches!(seg.ps, "i" | "u");
    let mut glide = vec![false; segs.len()];
    for k in 0..segs.len() {
        if !high(&segs[k]) {
            continue;
        }
        let next_vowel = vowel.get(k + 1).copied().unwrap_or(false);
        let prev_vowel = k > 0 && vowel[k - 1];
        if next_vowel {
            glide[k] = true;
        } else if prev_vowel && !(high(&segs[k - 1]) && glide[k - 1]) {
            glide[k] = true;
        }
    }
    for (seg, glide) in segs.iter_mut().zip(glide) {
        if glide {
            seg.kind = Kind::Glide;
            seg.ps = if seg.ps == "i" { "j" } else { "w" };
        }
    }
    // A word that is only a glide is a vowel: `y`, `u`.
    if !segs.iter().any(|seg| seg.kind == Kind::Vowel) {
        for seg in &mut segs {
            if seg.kind == Kind::Glide {
                seg.kind = Kind::Vowel;
                seg.ps = if seg.ps == "j" { "i" } else { "u" };
            }
        }
    }
    let nuclei: Vec<usize> = (0..segs.len())
        .filter(|&k| segs[k].kind == Kind::Vowel)
        .collect();
    let accented = nuclei.iter().position(|&k| segs[k].accent);
    let last = lower.last().copied().unwrap_or(' ');
    let penult = is_vowel_letter(last) || last == 'n' || last == 's';
    let stress = text::stressed(nuclei.len(), accented, penult);
    let lower_word: String = lower.iter().collect();
    let unstressed =
        nuclei.len() <= 2 && accented.is_none() && CLITICS.contains(&lower_word.as_str());
    let mut out = String::new();
    for (k, seg) in segs.iter().enumerate() {
        let prev = k.checked_sub(1).map(|j| &segs[j]);
        let next = segs.get(k + 1);
        let after_vowel = prev.is_some_and(|p| p.kind != Kind::Consonant);
        let ps = match seg.ps {
            // Soft between vowels and after most consonants.
            "b" if after_vowel || prev.is_some_and(|p| matches!(p.ps, "ɾ" | "r" | "s" | "l")) => {
                "β"
            }
            "d" if after_vowel || prev.is_some_and(|p| matches!(p.ps, "ɾ" | "r" | "s")) => "ð",
            "ɡ" if after_vowel || prev.is_some_and(|p| matches!(p.ps, "ɾ" | "r" | "s" | "l")) => {
                "ɣ"
            }
            "n" if next.is_some_and(|n| matches!(n.ps, "k" | "ɡ" | "x")) => "ŋ",
            "n" if next.is_some_and(|n| matches!(n.ps, "b" | "p" | "m")) => "m",
            "s" if next.is_some_and(|n| matches!(n.ps, "b" | "d" | "ɡ" | "m" | "n" | "l")) => "z",
            other => other,
        };
        if seg.kind == Kind::Vowel && !unstressed && nuclei.get(stress) == Some(&k) {
            out.push('ˈ');
        }
        out.push_str(ps);
    }
    out
}

/// Spanish text in phonemes.
pub fn phonemize(text: &str) -> String {
    let text = normalize(text);
    text::join(&text::tokenize(&text), |token| {
        token
            .split(['-', '\''])
            .filter(|part| !part.is_empty())
            .map(word)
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
            ("hola", "ˈola"),
            ("cómo", "kˈomo"),
            ("estás", "estˈas"),
            ("ciudad", "θjuðˈað"),
            ("bien", "bjˈen"),
            ("perro", "pˈero"),
            ("pero", "peɾo"),
            ("rosa", "rˈosa"),
            ("guerra", "ɡˈera"),
            ("pingüino", "piŋɡwˈino"),
            ("calle", "kˈaʎe"),
            ("niño", "nˈiɲo"),
            ("jamón", "xamˈon"),
            ("gente", "xˈente"),
            ("hablar", "aβlˈaɾ"),
            ("mucho", "mˈuʧo"),
            ("país", "paˈis"),
            ("mismo", "mˈizmo"),
            ("el", "el"),
            ("yo", "ʝˈo"),
            ("y", "i"),
        ] {
            assert_eq!(word(text), ps, "{text}");
        }
    }

    #[test]
    fn numbers_are_said() {
        assert_eq!(cardinal(21), "veintiuno");
        assert_eq!(cardinal(35), "treinta y cinco");
        assert_eq!(cardinal(100), "cien");
        assert_eq!(cardinal(101), "ciento uno");
        assert_eq!(cardinal(2_021), "dos mil veintiuno");
        assert_eq!(cardinal(21_000), "veintiún mil");
        assert_eq!(cardinal(1_000_000), "un millón");
        assert_eq!(cardinal(3_500_000), "tres millones quinientos mil");
        assert_eq!(
            normalize("Tengo 3,5 kilos y el 20%"),
            "Tengo tres coma cinco kilos y el veinte por ciento"
        );
    }

    #[test]
    fn a_sentence_keeps_its_marks() {
        assert_eq!(phonemize("¡Hola, amigo!"), "ˈola, amˈiɣo!");
    }
}
