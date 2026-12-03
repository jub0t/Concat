// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! What every language's reading shares: text cut into words, the marks
//! the model reads as pauses, and the spaces between; numbers found and
//! handed to the language to say; and the phonemes joined back up.

/// A piece of text as a language's rules see it.
#[derive(Clone, Debug, PartialEq)]
pub enum Token {
    /// Letters, with an apostrophe or a hyphen inside.
    Word(String),
    /// A mark the model reads: a pause or a quote.
    Mark(char),
    /// Anything else: a space between words.
    Space,
}

/// The marks the model reads, each as it knows it: other dashes as the
/// long one, guillemets and brackets as quotes and parentheses, the
/// Chinese and Japanese full stops and commas as their Latin forms.
pub fn mark(c: char) -> Option<char> {
    Some(match c {
        ';' | ':' | ',' | '.' | '!' | '?' | '—' | '…' | '"' | '(' | ')' | '“' | '”' => c,
        '–' => '—',
        '«' | '„' => '“',
        '»' => '”',
        '[' | '{' | '（' => '(',
        ']' | '}' | '）' => ')',
        '¿' | '¡' => return None,
        '。' | '．' => '.',
        '、' | '，' => ',',
        '！' => '!',
        '？' => '?',
        '：' => ':',
        '；' => ';',
        '「' | '『' | '《' | '【' => '“',
        '」' | '』' | '》' | '】' => '”',
        '।' | '॥' => '.',
        _ => return None,
    })
}

/// Words, marks and spaces. A word is a run of letters and combining
/// marks, with an apostrophe or hyphen inside it kept; anything that is
/// neither a letter nor a mark the model reads is a space.
pub fn tokenize(text: &str) -> Vec<Token> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut word = String::new();
    let letter = |c: char| c.is_alphabetic() || is_combining(c);
    for (index, &c) in chars.iter().enumerate() {
        let before = index > 0 && letter(chars[index - 1]);
        let after = chars.get(index + 1).is_some_and(|next| letter(*next));
        if letter(c) {
            word.push(c);
            continue;
        }
        if matches!(c, '\'' | '’' | '-') && before && after {
            word.push(if c == '’' { '\'' } else { c });
            continue;
        }
        if !word.is_empty() {
            tokens.push(Token::Word(std::mem::take(&mut word)));
        }
        match mark(c) {
            Some(m) => tokens.push(Token::Mark(m)),
            None if c == '-' && !before && !after => tokens.push(Token::Mark('—')),
            None => tokens.push(Token::Space),
        }
    }
    if !word.is_empty() {
        tokens.push(Token::Word(word));
    }
    tokens
}

/// A combining mark: an accent written apart, a Devanagari vowel sign.
pub fn is_combining(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F | 0x0900..=0x0903 | 0x093A..=0x094F | 0x0951..=0x0957 | 0x0962..=0x0963)
}

/// Each word's phonemes, the marks kept, joined with one space between
/// words and none before a mark that closes.
pub fn join(tokens: &[Token], mut word: impl FnMut(&str) -> String) -> String {
    let mut out = String::new();
    for token in tokens {
        match token {
            Token::Word(text) => {
                let ps = word(text);
                if ps.is_empty() {
                    continue;
                }
                if !out.is_empty() && !out.ends_with([' ', '(', '“', '"']) {
                    out.push(' ');
                }
                out.push_str(&ps);
            }
            Token::Mark(m) => {
                if ",.!?;:)”…".contains(*m) {
                    while out.ends_with(' ') {
                        out.pop();
                    }
                } else if !out.is_empty() && !out.ends_with(' ') && "(“—".contains(*m) {
                    out.push(' ');
                }
                out.push(*m);
            }
            Token::Space => {
                if !out.is_empty() && !out.ends_with(' ') {
                    out.push(' ');
                }
            }
        }
    }
    out.trim().to_owned()
}

/// Numbers in `text` handed to `say`: a run of digits with the grouping
/// mark `group` between thousands and one of `decimals` before a
/// fraction, and a `%` after it. `say` gets the digits of the whole part, those of the
/// fraction if any, and whether a percent sign followed, and answers in
/// words. A number run into letters gets a space on either side.
pub fn numbers(
    text: &str,
    group: char,
    decimals: &[char],
    mut say: impl FnMut(&str, Option<&str>, bool) -> String,
) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        let digit = |at: usize| chars.get(at).is_some_and(|c| c.is_ascii_digit());
        if !c.is_ascii_digit() {
            out.push(c);
            index += 1;
            continue;
        }
        let mut whole = String::new();
        let mut end = index;
        while end < chars.len() {
            if chars[end].is_ascii_digit() {
                whole.push(chars[end]);
                end += 1;
            } else if chars[end] == group
                && digit(end + 1)
                && digit(end + 2)
                && digit(end + 3)
                && !digit(end + 4)
            {
                end += 1;
            } else {
                break;
            }
        }
        let mut fraction = None;
        if end < chars.len() && decimals.contains(&chars[end]) && digit(end + 1) {
            let mut digits = String::new();
            end += 1;
            while digit(end) {
                digits.push(chars[end]);
                end += 1;
            }
            fraction = Some(digits);
        }
        let percent = chars.get(end) == Some(&'%');
        if percent {
            end += 1;
        }
        if out.chars().last().is_some_and(char::is_alphabetic) {
            out.push(' ');
        }
        out.push_str(&say(&whole, fraction.as_deref(), percent));
        if chars.get(end).is_some_and(|c| c.is_alphabetic()) {
            out.push(' ');
        }
        index = end;
    }
    out
}

/// A currency sign before a number moved after it as the unit's name -
/// `$5` as `5 dollars` - so the number is said first, as it is spoken.
/// `signs` pairs each sign with its unit; the longest sign is tried
/// first.
pub fn currency(text: &str, signs: &[(&str, &str)]) -> String {
    let mut signs: Vec<&(&str, &str)> = signs.iter().collect();
    signs.sort_by_key(|(sign, _)| std::cmp::Reverse(sign.len()));
    let mut out = String::with_capacity(text.len() + 16);
    let mut rest = text;
    'scan: while !rest.is_empty() {
        for (sign, unit) in &signs {
            if let Some(after) = rest.strip_prefix(sign) {
                let trimmed = after.trim_start();
                let number: String = trimmed
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == ',')
                    .collect();
                let number = number.trim_end_matches(['.', ',']);
                if !number.is_empty() && number.starts_with(|c: char| c.is_ascii_digit()) {
                    out.push_str(number);
                    out.push(' ');
                    out.push_str(unit);
                    rest = &trimmed[number.len()..];
                    continue 'scan;
                }
            }
        }
        let c = rest.chars().next().unwrap_or(' ');
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// Where the stress goes among a word's vowels, by the rule the Romance
/// languages share: on the vowel a written accent marks, else on the
/// last but one when the word ends as `penult` says, else on the last.
/// `nuclei` are the vowels' positions in the word.
pub fn stressed(nuclei: usize, accented: Option<usize>, penult: bool) -> usize {
    if nuclei == 0 {
        return 0;
    }
    if let Some(at) = accented {
        return at.min(nuclei - 1);
    }
    if penult && nuclei >= 2 {
        nuclei - 2
    } else {
        nuclei - 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_splits_into_words_marks_and_spaces() {
        assert_eq!(
            tokenize("¡Hola, l'amico!"),
            vec![
                Token::Space,
                Token::Word("Hola".into()),
                Token::Mark(','),
                Token::Space,
                Token::Word("l'amico".into()),
                Token::Mark('!'),
            ]
        );
        assert_eq!(tokenize("नमस्ते।")[0], Token::Word("नमस्ते".into()));
    }

    #[test]
    fn words_join_with_their_marks() {
        let tokens = tokenize("uno, (dos) tres.");
        assert_eq!(join(&tokens, str::to_uppercase), "UNO, (DOS) TRES.");
    }

    #[test]
    fn a_currency_sign_moves_after_its_number() {
        let signs = [("R$", "reais"), ("$", "dólares")];
        assert_eq!(currency("R$ 5,50 e $3.", &signs), "5,50 reais e 3 dólares.");
        assert_eq!(currency("$ sozinho", &signs), "$ sozinho");
    }

    #[test]
    fn numbers_are_found_with_the_languages_marks() {
        let said = numbers("1.234,5% y 7", '.', &[','], |whole, fraction, percent| {
            format!("[{whole}|{}|{percent}]", fraction.unwrap_or("-"))
        });
        assert_eq!(said, "[1234|5|true] y [7|-|false]");
        assert_eq!(numbers("mp3", '.', &[','], |w, _, _| w.to_owned()), "mp 3");
    }
}
