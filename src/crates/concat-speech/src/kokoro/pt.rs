// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Brazilian Portuguese in the model's phonemes, by rule.
//!
//! - Stress on a written accent, else on the last but one of a word that
//!   ends in a, e or o (with an s, or `am`, `em`, `ens`), else on the
//!   last.
//! - Unstressed final vowels reduce: `e` to `i`, `o` to `u`, `a` to `ɐ`;
//!   `t` and `d` before an `i` sound become `ʧ` and `ʤ` (`noite`, `dia`).
//! - Vowels before `m` or `n` closing a syllable are nasal (`campo`,
//!   `tempo`), as are `ã` and `õ`; final `-ão`, `-am` and `-em` are nasal
//!   diphthongs.
//! - `r` at the start of a word or doubled is the throat's `x`, between
//!   vowels a tap; `l` closing a syllable is `w` (`Brasil`); `lh`, `nh` and
//!   `ch` are `ʎ`, `ɲ` and `ʃ`; `s` between vowels is voiced.
//!
//! Numbers are said in words. Weak spots: whether an unaccented stressed e
//! or o is open is not written, and the closed sound is read; `x` is read
//! `ʃ` everywhere but `ex-` before a vowel.

use super::text;

const ONES: [&str; 20] = [
    "zero",
    "um",
    "dois",
    "três",
    "quatro",
    "cinco",
    "seis",
    "sete",
    "oito",
    "nove",
    "dez",
    "onze",
    "doze",
    "treze",
    "catorze",
    "quinze",
    "dezesseis",
    "dezessete",
    "dezoito",
    "dezenove",
];
const TENS: [&str; 10] = [
    "",
    "",
    "vinte",
    "trinta",
    "quarenta",
    "cinquenta",
    "sessenta",
    "setenta",
    "oitenta",
    "noventa",
];
const HUNDREDS: [&str; 10] = [
    "",
    "cento",
    "duzentos",
    "trezentos",
    "quatrocentos",
    "quinhentos",
    "seiscentos",
    "setecentos",
    "oitocentos",
    "novecentos",
];

/// A whole number in words, the parts joined with `e` as Portuguese joins
/// them: 123 is cento e vinte e três, 1.200 mil e duzentos.
pub fn cardinal(n: u64) -> String {
    match n {
        0..=19 => ONES[n as usize].to_owned(),
        20..=99 => {
            let (tens, ones) = (n / 10, n % 10);
            if ones == 0 {
                TENS[tens as usize].to_owned()
            } else {
                format!("{} e {}", TENS[tens as usize], ONES[ones as usize])
            }
        }
        100 => "cem".to_owned(),
        101..=999 => {
            let rest = n % 100;
            let head = HUNDREDS[(n / 100) as usize];
            if rest == 0 {
                head.to_owned()
            } else {
                format!("{head} e {}", cardinal(rest))
            }
        }
        1_000..=999_999 => {
            let (thousands, rest) = (n / 1000, n % 1000);
            let head = if thousands == 1 {
                "mil".to_owned()
            } else {
                format!("{} mil", cardinal(thousands))
            };
            match rest {
                0 => head,
                // `e` before a last part under a hundred or of whole
                // hundreds: mil e vinte, mil e duzentos, mil duzentos e um.
                _ if rest < 100 || rest % 100 == 0 => format!("{head} e {}", cardinal(rest)),
                _ => format!("{head} {}", cardinal(rest)),
            }
        }
        1_000_000..=999_999_999_999 => {
            let (millions, rest) = (n / 1_000_000, n % 1_000_000);
            let head = if millions == 1 {
                "um milhão".to_owned()
            } else {
                format!("{} milhões", cardinal(millions))
            };
            match rest {
                0 => head,
                _ if rest < 100 || rest % 100 == 0 && rest < 1000 => {
                    format!("{head} e {}", cardinal(rest))
                }
                _ => format!("{head} {}", cardinal(rest)),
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
    let text = text::currency(&text, &[("R$", "reais"), ("€", "euros"), ("$", "dólares")]);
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
            said.push_str(" vírgula ");
            said.push_str(
                &fraction
                    .parse()
                    .map(cardinal)
                    .unwrap_or_else(|_| digits(fraction)),
            );
        }
        if percent {
            said.push_str(" por cento");
        }
        said
    })
}

/// The short words read without a stress of their own.
const CLITICS: &[&str] = &[
    "o", "a", "os", "as", "um", "uma", "uns", "umas", "de", "do", "da", "dos", "das", "em", "no",
    "na", "nos", "nas", "por", "pelo", "pela", "com", "e", "ou", "que", "se", "me", "te", "lhe",
    "nem", "mas", "ao", "aos", "à", "às", "para", "pra",
];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Vowel,
    Glide,
    Consonant,
}

#[derive(Clone)]
struct Seg {
    ps: &'static str,
    kind: Kind,
    /// A written accent that marks the stress.
    accent: bool,
    /// A tilde, which marks the stress where no accent does.
    tilde: bool,
    /// Nasal: written with a tilde, or closed by `m` or `n`.
    nasal: bool,
    /// The nasal glide after a final `-ão`, `-am`, `-em`, `-ãe`, `-õe`.
    tail: &'static str,
}

/// A vowel letter: its sound when stressed, whether an accent marks the
/// stress on it, and whether a tilde makes it nasal.
fn vowel_of(c: char) -> Option<(&'static str, bool, bool)> {
    Some(match c {
        'a' => ("a", false, false),
        'e' => ("e", false, false),
        'i' => ("i", false, false),
        'o' => ("o", false, false),
        'u' | 'ü' => ("u", false, false),
        'á' | 'à' => ("a", true, false),
        'â' => ("ɐ", true, false),
        'ã' => ("ɐ", false, true),
        'é' => ("ɛ", true, false),
        'ê' => ("e", true, false),
        'í' => ("i", true, false),
        'ó' => ("ɔ", true, false),
        'ô' => ("o", true, false),
        'õ' => ("o", false, true),
        'ú' => ("u", true, false),
        _ => return None,
    })
}

fn is_vowel_letter(c: char) -> bool {
    vowel_of(c).is_some()
}

fn front(c: char) -> bool {
    matches!(c, 'e' | 'i' | 'é' | 'ê' | 'í')
}

/// One word in phonemes.
pub fn word(word: &str) -> String {
    let lower: Vec<char> = word.to_lowercase().chars().collect();
    let n = lower.len();
    let at = |i: usize| -> char { lower.get(i).copied().unwrap_or(' ') };
    let text: String = lower.iter().collect();
    // Where the word ends, a plural s aside.
    let end = if n > 1 && lower[n - 1] == 's' {
        n - 1
    } else {
        n
    };
    let mut segs: Vec<Seg> = Vec::new();
    let consonant = |segs: &mut Vec<Seg>, ps: &'static str, kind: Kind| {
        segs.push(Seg {
            ps,
            kind,
            accent: false,
            tilde: false,
            nasal: false,
            tail: "",
        })
    };
    let mut i = 0;
    while i < n {
        let c = lower[i];
        let next = at(i + 1);
        if let Some((ps, accent, tilde)) = vowel_of(c) {
            // -ão, -ãe, -õe: a nasal vowel and its glide.
            if tilde && matches!(next, 'o' | 'e') {
                segs.push(Seg {
                    ps,
                    kind: Kind::Vowel,
                    accent,
                    tilde,
                    nasal: true,
                    tail: if next == 'o' {
                        "ʊ\u{0303}"
                    } else {
                        "ɪ\u{0303}"
                    },
                });
                i += 2;
                continue;
            }
            // A vowel closed by m or n, before a consonant or at the end,
            // is nasal and the consonant is not said; at the end, -am and
            // -em close on a nasal glide.
            let closes =
                matches!(next, 'm' | 'n') && !is_vowel_letter(at(i + 2)) && at(i + 2) != 'h';
            let tail = if closes && (i + 2 == n || (i + 3 == n && at(i + 2) == 's')) {
                match ps {
                    "a" => "ʊ\u{0303}",
                    "e" | "ɛ" => "ɪ\u{0303}",
                    _ => "",
                }
            } else {
                ""
            };
            segs.push(Seg {
                ps,
                kind: Kind::Vowel,
                accent,
                tilde,
                nasal: tilde || closes,
                tail,
            });
            i += if closes { 2 } else { 1 };
            continue;
        }
        let (ps, step): (&'static str, usize) = match c {
            'c' if next == 'h' => ("ʃ", 2),
            'c' if front(next) => ("s", 1),
            'c' => ("k", 1),
            'ç' => ("s", 1),
            'l' if next == 'h' => ("ʎ", 2),
            'n' if next == 'h' => ("ɲ", 2),
            'r' if next == 'r' => ("x", 2),
            'r' if i == 0 || matches!(at(i.wrapping_sub(1)), 'n' | 'l' | 's') => ("x", 1),
            'r' => ("ɾ", 1),
            'q' if next == 'u' && front(at(i + 2)) => ("k", 2),
            'q' => ("k", 1),
            'g' if next == 'u' && front(at(i + 2)) => ("ɡ", 2),
            'g' if front(next) => ("ʒ", 1),
            'g' => ("ɡ", 1),
            'j' => ("ʒ", 1),
            's' if next == 's' => ("s", 2),
            's' if i > 0 && is_vowel_letter(at(i - 1)) && is_vowel_letter(next) => ("z", 1),
            's' if matches!(next, 'b' | 'd' | 'g' | 'l' | 'm' | 'n' | 'v') => ("z", 1),
            'x' if text.starts_with("ex") && i == 1 && is_vowel_letter(next) => ("z", 1),
            'x' => ("ʃ", 1),
            'z' if i + 1 == n => ("s", 1),
            'z' => ("z", 1),
            'h' => ("", 1),
            'l' if !is_vowel_letter(next) => {
                consonant(&mut segs, "w", Kind::Glide);
                i += 1;
                continue;
            }
            'b' => ("b", 1),
            'd' => ("d", 1),
            'f' => ("f", 1),
            'k' => ("k", 1),
            'l' => ("l", 1),
            'm' => ("m", 1),
            'n' => ("n", 1),
            'p' => ("p", 1),
            's' => ("s", 1),
            't' => ("t", 1),
            'v' => ("v", 1),
            'w' => ("w", 1),
            'y' => ("i", 1),
            _ => ("", 1),
        };
        if !ps.is_empty() {
            consonant(&mut segs, ps, Kind::Consonant);
        }
        i += step;
    }
    // Falling diphthongs: an unaccented i or u straight after another
    // vowel glides (`pai`, `mau`, `noite`, `viu`).
    for k in 1..segs.len() {
        if segs[k - 1].kind == Kind::Vowel
            && segs[k].kind == Kind::Vowel
            && !segs[k].accent
            && !segs[k].nasal
            && matches!(segs[k].ps, "i" | "u")
        {
            segs[k].kind = Kind::Glide;
            segs[k].ps = if segs[k].ps == "i" { "j" } else { "w" };
        }
    }
    let nuclei: Vec<usize> = (0..segs.len())
        .filter(|&k| segs[k].kind == Kind::Vowel)
        .collect();
    let accented = nuclei
        .iter()
        .position(|&k| segs[k].accent)
        .or_else(|| nuclei.iter().position(|&k| segs[k].tilde));
    let bare: String = lower[..end].iter().collect();
    let penult = bare.ends_with(['a', 'e', 'o'])
        || text.ends_with("am")
        || text.ends_with("em")
        || text.ends_with("ens");
    let stress = text::stressed(nuclei.len(), accented, penult);
    let unstressed = accented.is_none() && nuclei.len() <= 2 && CLITICS.contains(&text.as_str());
    let stressed_at = if unstressed {
        usize::MAX
    } else {
        nuclei.get(stress).copied().unwrap_or(usize::MAX)
    };
    let last_nucleus = nuclei.last().copied();
    // Reductions: the vowels of an unstressed final syllable, a after the
    // stress, and the open vowels anywhere but under it.
    for &k in &nuclei {
        if k == stressed_at || segs[k].nasal {
            continue;
        }
        let final_syllable = Some(k) == last_nucleus;
        let after_stress = stressed_at != usize::MAX && k > stressed_at;
        segs[k].ps = match segs[k].ps {
            "e" | "ɛ" if final_syllable => "i",
            "o" | "ɔ" if final_syllable => "u",
            "a" if final_syllable || after_stress => "ɐ",
            "ɛ" => "e",
            "ɔ" => "o",
            other => other,
        };
    }
    let mut out = String::new();
    for (k, seg) in segs.iter().enumerate() {
        let next = segs.get(k + 1);
        let mut ps = seg.ps;
        // t and d before an i sound: `noite`, `dia`.
        if seg.kind == Kind::Consonant && next.is_some_and(|next| matches!(next.ps, "i" | "j")) {
            ps = match ps {
                "t" => "ʧ",
                "d" => "ʤ",
                other => other,
            };
        }
        if seg.kind == Kind::Vowel && k == stressed_at {
            out.push('ˈ');
        }
        if seg.kind == Kind::Vowel && seg.nasal {
            out.push_str(if ps == "a" { "ɐ" } else { ps });
            out.push('\u{0303}');
            out.push_str(seg.tail);
            continue;
        }
        out.push_str(ps);
    }
    out
}

/// Brazilian Portuguese text in phonemes.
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
            ("casa", "kˈazɐ"),
            ("noite", "nˈojʧi"),
            ("dia", "ʤˈiɐ"),
            ("Brasil", "bɾazˈiw"),
            ("rio", "xˈiu"),
            ("carro", "kˈaxu"),
            ("filho", "fˈiʎu"),
            ("tempo", "tˈe\u{303}pu"),
            ("pão", "pˈɐ̃ʊ̃"),
            ("café", "kafˈɛ"),
            ("você", "vosˈe"),
            ("obrigado", "obɾiɡˈadu"),
            ("chuva", "ʃˈuvɐ"),
            ("de", "ʤi"),
        ] {
            assert_eq!(word(text), ps, "{text}");
        }
    }

    #[test]
    fn numbers_are_said() {
        assert_eq!(cardinal(21), "vinte e um");
        assert_eq!(cardinal(100), "cem");
        assert_eq!(cardinal(123), "cento e vinte e três");
        assert_eq!(cardinal(1_200), "mil e duzentos");
        assert_eq!(cardinal(1_201), "mil duzentos e um");
        assert_eq!(cardinal(2_000_000), "dois milhões");
        assert_eq!(normalize("R$ 5,50"), "cinco vírgula cinquenta reais");
    }
}
